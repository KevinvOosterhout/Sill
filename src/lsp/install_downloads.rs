use std::env::consts::{ARCH, OS};

pub(super) struct Download {
    pub url: String,
    pub file: String,
}

pub(super) fn for_program(program: &str) -> Option<Download> {
    if program == "lemminx" {
        return Some(Download {
            url:
                "https://download.eclipse.org/lemminx/releases/0.31.2/org.eclipse.lemminx-uber.jar"
                    .into(),
            file: "org.eclipse.lemminx-uber.jar".into(),
        });
    }
    let exe = if cfg!(windows) { ".exe" } else { "" };
    if program == "dart" {
        let platform = match OS {
            "linux" | "macos" | "windows" => OS,
            _ => return None,
        };
        let architecture = match ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            _ => return None,
        };
        return Some(Download {
            url: format!(
                "https://storage.googleapis.com/dart-archive/channels/stable/release/latest/sdk/dartsdk-{platform}-{architecture}-release.zip"
            ),
            file: format!("dart-sdk/bin/dart{exe}"),
        });
    }
    let (release, asset, file) = match program {
        "marksman" => {
            let asset = match (OS, ARCH) {
                ("macos", "aarch64" | "x86_64") => "marksman-macos",
                ("linux", "aarch64") if cfg!(target_env = "musl") => "marksman-linux-musl-arm64",
                ("linux", "x86_64") if cfg!(target_env = "musl") => "marksman-linux-musl-x64",
                ("linux", "aarch64") => "marksman-linux-arm64",
                ("linux", "x86_64") => "marksman-linux-x64",
                ("windows", "x86_64") => "marksman.exe",
                _ => return None,
            };
            (
                "artempyanykh/marksman/releases/download/2026-02-08",
                asset.into(),
                format!("marksman{exe}"),
            )
        }
        "taplo" => {
            let platform = match (OS, ARCH) {
                ("macos", "aarch64" | "x86_64") => "darwin",
                ("linux" | "windows", "aarch64" | "x86_64" | "x86") => OS,
                _ => return None,
            };
            let extension = if cfg!(windows) { "zip" } else { "gz" };
            (
                "tamasfe/taplo/releases/download/0.10.0",
                format!("taplo-{platform}-{ARCH}.{extension}"),
                format!("taplo{exe}"),
            )
        }
        "clangd" => {
            let platform = match (OS, ARCH) {
                ("macos", "aarch64" | "x86_64") => "mac",
                ("linux" | "windows", "x86_64") => OS,
                _ => return None,
            };
            let version = "23.1.0";
            (
                "clangd/clangd/releases/download/23.1.0",
                format!("clangd-{platform}-{version}.zip"),
                format!("clangd_{version}/bin/clangd{exe}"),
            )
        }
        "djls" => {
            let platform = match (OS, ARCH) {
                ("macos", "aarch64") => "darwin-arm64",
                ("macos", "x86_64") => "darwin-x64",
                ("linux", "aarch64") => "linux-arm64",
                ("linux", "x86_64") => "linux-x64",
                ("windows", "x86_64") => "windows-x64",
                _ => return None,
            };
            let archive = format!("django-language-server-v6.1.1-{platform}");
            let extension = if cfg!(windows) { "zip" } else { "tar.gz" };
            (
                "joshuadavidthomas/django-language-server/releases/download/v6.1.1",
                format!("{archive}.{extension}"),
                format!("{archive}/djls{exe}"),
            )
        }
        "jinja-lsp" => {
            let target = match (OS, ARCH) {
                ("macos", "x86_64" | "aarch64") => format!("{ARCH}-apple-darwin"),
                ("linux", "x86_64" | "aarch64") => format!(
                    "{ARCH}-unknown-linux-{}",
                    if cfg!(target_env = "musl") {
                        "musl"
                    } else {
                        "gnu"
                    }
                ),
                ("windows", "x86_64" | "aarch64") => format!("{ARCH}-pc-windows-msvc.exe"),
                _ => return None,
            };
            (
                "uros-5/jinja-lsp/releases/download/v0.2.3",
                format!("jinja-lsp-{target}"),
                format!("jinja-lsp{exe}"),
            )
        }
        _ => return None,
    };
    Some(Download {
        url: format!("https://github.com/{release}/{asset}"),
        file,
    })
}
