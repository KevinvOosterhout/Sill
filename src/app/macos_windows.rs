use objc2::{AnyThread, MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSApplication, NSImage, NSScreen, NSView, NSWindow, NSWindowButton, NSWindowOrderingMode,
    NSWindowStyleMask, NSWindowTabbingMode,
};
use objc2_foundation::{NSData, NSNumber, NSPoint, NSString};
use std::io;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayIsBuiltin(display: u32) -> i32;
}

/// Give the running application its own image even when LaunchServices cached
/// an iconless development build or Sill was launched directly through Cargo.
pub(crate) fn set_dock_icon() {
    let Some(thread) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(include_bytes!("../../assets/Sill.icns"));
    if let Some(icon) = NSImage::initWithData(NSImage::alloc(), &data) {
        let app = NSApplication::sharedApplication(thread);
        // SAFETY: AppKit requires a non-null NSImage and main-thread access.
        unsafe { app.setApplicationIconImage(Some(&icon)) };
    }
}

#[derive(Default)]
pub(crate) struct WindowControls(Option<isize>);

impl WindowControls {
    pub(crate) fn window_number(&self) -> Option<isize> {
        self.0
    }

    pub(crate) fn windows_before_creation(&self) -> Option<Vec<isize>> {
        let app = NSApplication::sharedApplication(MainThreadMarker::new()?);
        if self
            .0
            .and_then(|number| app.windowWithWindowNumber(number))
            .is_some()
        {
            return None;
        }
        Some(
            app.windows()
                .iter()
                .map(|window| window.windowNumber())
                .collect(),
        )
    }

    pub(crate) fn attach(&mut self, existing_windows: &[isize]) {
        let Some(thread) = MainThreadMarker::new() else {
            return;
        };
        // eframe creates the native project window before running its immediate viewport callback.
        let app = NSApplication::sharedApplication(thread);
        if let Some(window) = app.windows().iter().find(|window| {
            project_window(window) && !existing_windows.contains(&window.windowNumber())
        }) {
            self.0 = Some(window.windowNumber());
        }
    }

    pub(crate) fn center_vertically(&self, center_from_top: f64) {
        let (Some(thread), Some(number)) = (MainThreadMarker::new(), self.0) else {
            return;
        };
        let app = NSApplication::sharedApplication(thread);
        let Some(window) = app.windowWithWindowNumber(number) else {
            return;
        };
        if !window.isVisible() || window.styleMask().contains(NSWindowStyleMask::FullScreen) {
            return;
        }
        let Some(content) = window.contentView() else {
            return;
        };
        let bounds = content.bounds();
        let center = if content.isFlipped() {
            bounds.min().y + center_from_top
        } else {
            bounds.max().y - center_from_top
        };
        for kind in [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ] {
            let Some(button) = window.standardWindowButton(kind) else {
                continue;
            };
            // We only read the superview of an AppKit-owned control on the main thread.
            let Some(parent) = (unsafe { button.superview() }) else {
                continue;
            };
            let frame = button.frame();
            let half_height = frame.size.height / 2.0;
            let bottom = if content.isFlipped() {
                center + half_height
            } else {
                center - half_height
            };
            let bottom = NSPoint::new(0.0, bottom);
            let parent_bottom = content.convertPoint_toView(bottom, Some(&parent)).y;
            let bounds = parent.bounds();
            if parent_bottom < bounds.min().y || parent_bottom > bounds.max().y {
                // Both native title-bar views must contain the full button for hit testing.
                // The content view's parent is the shared window frame and stays in place.
                let (container, window_frame) =
                    unsafe { (parent.superview(), content.superview()) };
                if let (Some(container), Some(window_frame)) = (container, window_frame)
                    && !std::ptr::eq::<NSView>(&*container, &*window_frame)
                {
                    extend_titlebar(&container, &content, bottom);
                }
                extend_titlebar(&parent, &content, bottom);
            }
            let center = content.convertPoint_toView(NSPoint::new(0.0, center), Some(&parent));
            let y = center.y - half_height;
            let frame = button.frame();
            if (frame.origin.y - y).abs() > 0.01 {
                button.setFrameOrigin(NSPoint::new(frame.origin.x, y));
            }
        }
    }
}

fn extend_titlebar(view: &NSView, content: &NSView, bottom: NSPoint) {
    // Both views belong to the same window and are accessed on the main thread.
    let Some(parent) = (unsafe { view.superview() }) else {
        return;
    };
    let bottom = content.convertPoint_toView(bottom, Some(&parent)).y;
    let mut frame = view.frame();
    if parent.isFlipped() {
        if bottom > frame.max().y {
            frame.size.height = bottom - frame.min().y;
            view.setFrame(frame);
        }
    } else if bottom < frame.min().y {
        frame.size.height = frame.max().y - bottom;
        frame.origin.y = bottom;
        view.setFrame(frame);
    }
}

pub(super) fn move_to_builtin_display() -> io::Result<()> {
    let thread = main_thread()?;
    let app = NSApplication::sharedApplication(thread);
    let window = active_project(&app)?;
    if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
        return Err(io::Error::other(
            "Exit full screen before moving this project window.",
        ));
    }
    let display = NSScreen::screens(thread)
        .iter()
        .find(|screen| built_in(screen))
        .ok_or_else(|| io::Error::other("There is no active built-in display."))?;
    if window.screen().is_some_and(|screen| built_in(&screen)) {
        return Ok(());
    }

    let visible = display.visibleFrame();
    let mut frame = window.frame();
    frame.size.width = frame.size.width.min(visible.size.width);
    frame.size.height = frame.size.height.min(visible.size.height);
    frame.origin.x = visible.origin.x + (visible.size.width - frame.size.width) / 2.0;
    frame.origin.y = visible.origin.y + (visible.size.height - frame.size.height) / 2.0;
    window.setFrame_display(frame, true);
    Ok(())
}

pub(super) fn merge_project_windows() -> io::Result<()> {
    let app = NSApplication::sharedApplication(main_thread()?);
    let main = active_project(&app)?;
    let windows: Vec<_> = app
        .windows()
        .iter()
        .filter(|window| project_window(window))
        .collect();
    if windows.len() < 2 {
        return Err(io::Error::other("Open more than one project window."));
    }
    if windows.iter().any(|window| {
        window.isMiniaturized()
            || window.styleMask().contains(NSWindowStyleMask::FullScreen)
            || !window.styleMask().contains(NSWindowStyleMask::Titled)
    }) {
        return Err(io::Error::other(
            "Restore minimized or full-screen project windows before merging.",
        ));
    }

    let identifier = NSString::from_str("Sill.ProjectWindow");
    for window in &windows {
        window.setTabbingIdentifier(&identifier);
        window.setTabbingMode(NSWindowTabbingMode::Preferred);
    }
    for window in &windows {
        if window.windowNumber() != main.windowNumber()
            && !main.tabbedWindows().is_some_and(|tabs| {
                tabs.iter()
                    .any(|tab| tab.windowNumber() == window.windowNumber())
            })
        {
            main.addTabbedWindow_ordered(window, NSWindowOrderingMode::Below);
        }
    }
    if main
        .tabbedWindows()
        .is_none_or(|tabs| tabs.len() < windows.len())
    {
        return Err(io::Error::other(
            "macOS could not group every project window.",
        ));
    }
    Ok(())
}

fn main_thread() -> io::Result<MainThreadMarker> {
    MainThreadMarker::new()
        .ok_or_else(|| io::Error::other("Window controls require the macOS main thread."))
}

fn active_project(app: &NSApplication) -> io::Result<Retained<NSWindow>> {
    app.keyWindow()
        .filter(|window| project_window(window))
        .ok_or_else(|| io::Error::other("Focus a Sill project window first."))
}

fn project_window(window: &NSWindow) -> bool {
    window.title().to_string().ends_with(" — Sill")
}

fn built_in(screen: &NSScreen) -> bool {
    let key = NSString::from_str("NSScreenNumber");
    screen
        .deviceDescription()
        .objectForKey(&key)
        .and_then(|object| object.downcast::<NSNumber>().ok())
        .is_some_and(|number| {
            // NSScreenNumber is the Core Graphics display ID for this NSScreen.
            unsafe { CGDisplayIsBuiltin(number.unsignedIntValue()) != 0 }
        })
}
