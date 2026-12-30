use eframe::egui::{self, Color32};
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

const SETTINGS_DIR: &str = ".sill";
const IMPORTED_ARTWORK: &str = "project-artwork.png";
const TEXT_ICON: &str = "project-text-icon.json";
const MAX_TEXT_ICON_BYTES: u64 = 1024;
const ARTWORK_FILES: [&str; 4] = [IMPORTED_ARTWORK, "icon.png", "icon.jpg", "icon.jpeg"];
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_DIMENSION: u32 = 4096;
const MAX_PIXELS: u64 = 4 * 1024 * 1024;
const MAX_TEXTURE_SIZE: u32 = 192;
const MAX_CACHE_ENTRIES: usize = 48;

mod dialog;
pub use dialog::Dialog;

#[derive(Default)]
pub struct ArtworkCache {
    badges: VecDeque<(PathBuf, Badge)>,
}

enum Badge {
    Loading(Receiver<LoadedBadge>),
    Image(egui::TextureHandle),
    Text(TextIcon),
    Default,
}

enum LoadedBadge {
    Image(DynamicImage),
    Text(TextIcon),
    Default,
}

impl LoadedBadge {
    fn read(root: &Path) -> Self {
        let text = read_text_icon(root).ok().flatten();
        if let Some(icon) = text.as_deref().and_then(decode_text_icon) {
            Self::Text(icon)
        } else if let Some(image) = project_image(root) {
            Self::Image(image)
        } else {
            Self::Default
        }
    }

    fn upload(self, ctx: &egui::Context, root: &Path) -> Badge {
        match self {
            Self::Image(image) => {
                let pixels = image.into_rgba8();
                let size = [pixels.width() as usize, pixels.height() as usize];
                let image = egui::ColorImage::from_rgba_unmultiplied(size, pixels.as_raw());
                Badge::Image(ctx.load_texture(
                    format!("project artwork {}", root.display()),
                    image,
                    egui::TextureOptions::LINEAR,
                ))
            }
            Self::Text(icon) => Badge::Text(icon),
            Self::Default => Badge::Default,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct TextIcon {
    letters: String,
    background: [u8; 3],
}

impl TextIcon {
    fn for_project(root: &Path, name: &str) -> Self {
        let [red, green, blue, _] = project_colors(root).0.to_array();
        Self {
            letters: monogram(name),
            background: [red, green, blue],
        }
    }

    fn valid(&self) -> bool {
        (1..=2).contains(&self.letters.chars().count())
            && self.letters.chars().all(char::is_alphanumeric)
    }
}

impl ArtworkCache {
    pub fn badge(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        name: &str,
        size: f32,
    ) -> egui::Response {
        let (rect, response) =
            ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
        if !ui.is_rect_visible(rect) {
            return response;
        }

        match self.cached_badge(ui.ctx(), root) {
            Badge::Image(texture) => paint_image(ui, rect, texture),
            Badge::Text(icon) => paint_text_icon(ui, rect, root, icon),
            Badge::Loading(_) | Badge::Default => {
                paint_monogram(ui, rect, &monogram(name), project_colors(root));
            }
        }
        response
    }

    pub fn invalidate(&mut self, root: &Path) {
        self.badges.retain(|(previous, _)| previous != root);
    }

    fn cached_badge(&mut self, ctx: &egui::Context, root: &Path) -> &Badge {
        let position = self.badges.iter().position(|(path, _)| path == root);
        let mut entry =
            if let Some(entry) = position.and_then(|position| self.badges.remove(position)) {
                entry
            } else {
                let path = root.to_path_buf();
                let badge = background(ctx, move || LoadedBadge::read(&path))
                    .map_or(Badge::Default, Badge::Loading);
                if self.badges.len() == MAX_CACHE_ENTRIES {
                    self.badges.pop_front();
                }
                (root.into(), badge)
            };
        if let Badge::Loading(job) = &entry.1 {
            match job.try_recv() {
                Ok(loaded) => entry.1 = loaded.upload(ctx, root),
                Err(TryRecvError::Disconnected) => entry.1 = Badge::Default,
                Err(TryRecvError::Empty) => {
                    // The launcher and project window can share an in-flight load.
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                }
            }
        }
        self.badges.push_back(entry);
        &self.badges.back().expect("badge added to cache").1
    }
}

fn background<T: Send + 'static>(
    ctx: &egui::Context,
    task: impl FnOnce() -> T + Send + 'static,
) -> io::Result<Receiver<T>> {
    let (sender, receiver) = mpsc::channel();
    let viewport = ctx.viewport_id();
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("sill-project-icon".into())
        .spawn(move || {
            if sender.send(task()).is_ok() {
                ctx.request_repaint_of(viewport);
            }
        })?;
    Ok(receiver)
}

fn set_image(root: &Path, source: &Path) -> io::Result<()> {
    let artwork = read_image(source)?;
    let directory = create_artwork_directory(root)?;
    let destination = directory.join(IMPORTED_ARTWORK);
    is_regular_file(&destination)?;

    let mut temporary = tempfile::NamedTempFile::new_in(&directory)?;
    artwork
        .write_to(temporary.as_file_mut(), ImageFormat::Png)
        .map_err(io::Error::other)?;
    temporary.as_file().sync_all()?;
    temporary.persist(destination)?;
    Ok(())
}

fn clear_image(root: &Path) -> io::Result<()> {
    let directory = match artwork_directory(root) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let path = directory.join(IMPORTED_ARTWORK);
    if is_regular_file(&path)? {
        match fs::remove_file(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            result => result?,
        }
    }
    Ok(())
}

fn read_text_icon(root: &Path) -> io::Result<Option<Vec<u8>>> {
    let path = match artwork_directory(root) {
        Ok(directory) => directory.join(TEXT_ICON),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !is_regular_file(&path)? {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_TEXT_ICON_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_TEXT_ICON_BYTES {
        return Err(invalid_artwork(
            "The project text icon settings are too large.",
        ));
    }
    Ok(Some(bytes))
}

fn decode_text_icon(bytes: &[u8]) -> Option<TextIcon> {
    serde_json::from_slice::<TextIcon>(bytes)
        .ok()
        .filter(TextIcon::valid)
}

fn check_text_icon(root: &Path, expected: Option<&[u8]>) -> io::Result<()> {
    if read_text_icon(root)?.as_deref() != expected {
        return Err(io::Error::other(
            "The text icon changed on disk. Reopen Project Image to load the latest version.",
        ));
    }
    Ok(())
}

fn set_text_icon(root: &Path, icon: &TextIcon, expected: Option<&[u8]>) -> io::Result<()> {
    if !icon.valid() {
        return Err(invalid_artwork("Enter one or two letters or digits."));
    }
    let directory = create_artwork_directory(root)?;
    let temporary = tempfile::NamedTempFile::new_in(&directory)?;
    serde_json::to_writer(temporary.as_file(), icon)?;
    temporary.as_file().sync_all()?;
    check_text_icon(root, expected)?;
    let path = directory.join(TEXT_ICON);
    if expected.is_some() {
        temporary.persist(path)?;
    } else {
        temporary.persist_noclobber(path)?;
    }
    Ok(())
}

fn clear_text_icon(root: &Path, expected: Option<&[u8]>) -> io::Result<()> {
    check_text_icon(root, expected)?;
    if expected.is_some() {
        fs::remove_file(artwork_directory(root)?.join(TEXT_ICON))?;
    }
    Ok(())
}

fn project_image(root: &Path) -> Option<DynamicImage> {
    let directory = artwork_directory(root).ok()?;
    ARTWORK_FILES.iter().find_map(|file| {
        let path = directory.join(file);
        is_regular_file(&path)
            .ok()
            .filter(|regular| *regular)
            .and_then(|_| read_image(&path).ok())
    })
}

fn artwork_directory(root: &Path) -> io::Result<PathBuf> {
    let directory = root.join(SETTINGS_DIR);
    if fs::symlink_metadata(&directory)?.is_dir() {
        Ok(directory)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The .sill path must be a regular directory.",
        ))
    }
}

fn create_artwork_directory(root: &Path) -> io::Result<PathBuf> {
    match fs::create_dir(root.join(SETTINGS_DIR)) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    artwork_directory(root)
}

fn is_regular_file(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Project artwork must be a regular file.",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn read_image(path: &Path) -> io::Result<DynamicImage> {
    if !fs::metadata(path)?.is_file() {
        return Err(invalid_artwork("Choose a PNG or JPEG file."));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(invalid_artwork("Project artwork must be 8 MiB or smaller."));
    }
    let format = image::guess_format(&bytes).ok();
    let Some(format @ (ImageFormat::Png | ImageFormat::Jpeg)) = format else {
        return Err(invalid_artwork("Choose a PNG or JPEG image."));
    };
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(64 * 1024 * 1024);
    let reader = || {
        let mut reader = ImageReader::with_format(Cursor::new(&bytes), format);
        reader.limits(limits.clone());
        reader
    };
    let (width, height) = reader().into_dimensions().map_err(invalid_image_data)?;
    if width == 0
        || height == 0
        || width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(invalid_artwork(
            "Use an image within 4096 pixels per side and 4 megapixels overall.",
        ));
    }
    let image = reader().decode().map_err(invalid_image_data)?;
    if width <= MAX_TEXTURE_SIZE && height <= MAX_TEXTURE_SIZE {
        return Ok(image);
    }
    Ok(image.resize(
        MAX_TEXTURE_SIZE,
        MAX_TEXTURE_SIZE,
        image::imageops::FilterType::Lanczos3,
    ))
}

fn invalid_image_data(error: image::ImageError) -> io::Error {
    match error {
        image::ImageError::Limits(_) => {
            invalid_artwork("Use an image within 4096 pixels per side and 4 megapixels overall.")
        }
        _ => invalid_artwork("Couldn’t read this PNG or JPEG image."),
    }
}

fn invalid_artwork(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn paint_image(ui: &egui::Ui, rect: egui::Rect, texture: &egui::TextureHandle) {
    let radius = badge_radius(rect);
    ui.painter()
        .rect_filled(rect, radius, ui.visuals().widgets.inactive.weak_bg_fill);
    let pixels = texture.size_vec2();
    let max_size = (rect.width() - 3.0).max(0.0);
    let fitted = pixels * (max_size / pixels.x.max(pixels.y));
    egui::Image::new(texture)
        .corner_radius(radius.saturating_sub(2))
        .paint_at(ui, egui::Rect::from_center_size(rect.center(), fitted));
}

fn paint_text_icon(ui: &egui::Ui, rect: egui::Rect, root: &Path, icon: &TextIcon) {
    let [red, green, blue] = icon.background;
    let fill = Color32::from_rgb(red, green, blue);
    let (default_fill, default_ink) = project_colors(root);
    let ink = if fill == default_fill {
        default_ink
    } else {
        let linear = egui::Rgba::from(fill);
        let luminance = 0.2126 * linear.r() + 0.7152 * linear.g() + 0.0722 * linear.b();
        if luminance > 0.179 {
            Color32::BLACK
        } else {
            Color32::WHITE
        }
    };
    paint_monogram(ui, rect, &icon.letters, (fill, ink));
}

fn paint_monogram(ui: &egui::Ui, rect: egui::Rect, letters: &str, (fill, ink): (Color32, Color32)) {
    let painter = ui.painter();
    let radius = badge_radius(rect);
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(
        rect,
        radius,
        egui::Stroke::new(1.0_f32, ink.gamma_multiply(0.22)),
        egui::StrokeKind::Inside,
    );

    painter.text(
        rect.center() + egui::vec2(0.0, -0.5),
        egui::Align2::CENTER_CENTER,
        letters,
        egui::FontId::proportional((rect.width() * 0.39).clamp(8.0, 20.0)),
        ink,
    );
}

fn badge_radius(rect: egui::Rect) -> u8 {
    (rect.width() * 0.21).round().clamp(3.0, 10.0) as u8
}

fn monogram(name: &str) -> String {
    let mut words = name
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty());
    let Some(first) = words.next() else {
        return "P".into();
    };
    let mut leading = first.chars();
    let first = leading.next().expect("nonempty word");
    let second = words
        .next()
        .and_then(|word| word.chars().next())
        .or_else(|| leading.next());
    std::iter::once(first)
        .chain(second)
        .flat_map(char::to_uppercase)
        .take(2)
        .collect()
}

fn project_colors(root: &Path) -> (Color32, Color32) {
    const PALETTES: [(Color32, Color32); 7] = [
        (
            Color32::from_rgb(28, 65, 60),
            Color32::from_rgb(153, 234, 205),
        ),
        (
            Color32::from_rgb(45, 54, 91),
            Color32::from_rgb(193, 205, 255),
        ),
        (
            Color32::from_rgb(71, 52, 48),
            Color32::from_rgb(255, 199, 171),
        ),
        (
            Color32::from_rgb(57, 48, 77),
            Color32::from_rgb(221, 193, 252),
        ),
        (
            Color32::from_rgb(33, 61, 81),
            Color32::from_rgb(169, 218, 249),
        ),
        (
            Color32::from_rgb(69, 60, 38),
            Color32::from_rgb(248, 219, 154),
        ),
        (
            Color32::from_rgb(70, 47, 64),
            Color32::from_rgb(248, 186, 218),
        ),
    ];
    let hash = root
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(2_166_136_261_u32, |hash, byte| {
            (hash ^ u32::from(*byte)).wrapping_mul(16_777_619)
        });
    PALETTES[hash as usize % PALETTES.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imported_artwork_overrides_manual_artwork_until_cleared() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("logo.jpeg");
        let custom = image::RgbImage::from_pixel(350, 50, image::Rgb([222, 120, 26]));
        custom.save(&source).unwrap();
        let directory = root.path().join(SETTINGS_DIR);
        fs::create_dir(&directory).unwrap();
        let manual = image::RgbaImage::from_pixel(3, 5, image::Rgba([32, 132, 222, 255]));
        manual.save(directory.join("icon.png")).unwrap();

        assert_eq!(project_image(root.path()).unwrap().width(), 3);
        set_image(root.path(), &source).unwrap();
        assert!(directory.join(IMPORTED_ARTWORK).exists());
        assert_eq!(
            project_image(root.path()).unwrap().width(),
            MAX_TEXTURE_SIZE
        );
        assert!(set_image(root.path(), &directory).is_err());
        clear_image(root.path()).unwrap();

        assert!(!directory.join(IMPORTED_ARTWORK).exists());
        assert_eq!(project_image(root.path()).unwrap().height(), 5);
    }

    #[test]
    fn projects_get_compact_monograms() {
        assert_eq!(monogram("sill-labs"), "SL");
        assert_eq!(monogram("orchard"), "OR");
        assert_eq!(monogram("é"), "É");
        assert_eq!(monogram("--"), "P");
    }

    #[test]
    fn text_icon_overrides_an_image_until_reset() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path();
        let source = root.join("logo.png");
        image::RgbImage::new(4, 4).save(&source).unwrap();
        set_image(root, &source)?;
        let icon = TextIcon {
            letters: "É2".into(),
            background: [23, 45, 67],
        };
        set_text_icon(root, &icon, None)?;

        assert!(matches!(LoadedBadge::read(root), LoadedBadge::Text(saved) if saved == icon));
        let expected = read_text_icon(root)?.unwrap();
        assert!(clear_text_icon(root, None).is_err());
        assert!(set_text_icon(root, &icon, None).is_err());
        clear_text_icon(root, Some(&expected))?;

        assert!(matches!(LoadedBadge::read(root), LoadedBadge::Image(_)));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn artwork_does_not_follow_links_inside_the_project() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let image = outside.path().join("icon.png");
        image::RgbImage::new(2, 2).save(&image).unwrap();
        let settings = root.path().join(SETTINGS_DIR);
        symlink(outside.path(), &settings).unwrap();

        assert!(project_image(root.path()).is_none());
        assert!(set_image(root.path(), &image).is_err());
        assert!(clear_image(root.path()).is_err());
        assert!(image.exists());

        fs::remove_file(&settings).unwrap();
        fs::create_dir(&settings).unwrap();
        symlink(&image, settings.join(IMPORTED_ARTWORK)).unwrap();
        assert!(project_image(root.path()).is_none());
        assert!(set_image(root.path(), &image).is_err());
        assert!(clear_image(root.path()).is_err());
        assert!(image.exists());
    }
}
