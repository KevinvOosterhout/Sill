use super::install::Installed;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Server {
    pub command: Vec<String>,
    pub initialization_options: Value,
    pub settings: Value,
    pub language_id: Option<String>,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            command: Vec::new(),
            initialization_options: Value::Null,
            settings: json!({}),
            language_id: None,
        }
    }
}

impl Server {
    pub fn set_python_interpreter(&mut self, path: &Path) {
        if !self.settings.is_object() {
            self.settings = json!({});
        }
        if !self.settings["python"].is_object() {
            self.settings["python"] = json!({});
        }
        self.settings["python"]["pythonPath"] = json!(path);
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub servers: BTreeMap<String, Server>,
    pub extensions: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Language {
    pub key: String,
    pub id: String,
}

pub fn settings_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("sill/language-servers.json"))
}

impl Settings {
    pub fn load() -> Result<Self, String> {
        let Some(path) = settings_path() else {
            return Ok(Self::default());
        };
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| format!("Language server settings: {error}")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("Language server settings: {error}")),
        }
    }

    pub fn language(&self, path: &Path, root: &Path) -> Option<Language> {
        let filename = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let (key, id) = if let Some(language) = self.extensions.get(&extension) {
            (language.as_str(), language.as_str())
        } else {
            match extension.as_str() {
                "rs" => ("rust", "rust"),
                "py" | "pyi" | "pyw" => ("python", "python"),
                "js" | "mjs" | "cjs" => ("typescript", "javascript"),
                "jsx" => ("typescript", "javascriptreact"),
                "ts" | "mts" | "cts" => ("typescript", "typescript"),
                "tsx" => ("typescript", "typescriptreact"),
                "vue" => ("vue", "vue"),
                "svelte" => ("svelte", "svelte"),
                "astro" => ("astro", "astro"),
                "html" | "htm" if root.join("angular.json").is_file() => ("angular", "html"),
                "djhtml" => ("django", "htmldjango"),
                "html"
                    if filename.ends_with(".dj.html")
                        || (root.join("manage.py").is_file()
                            && path.strip_prefix(root).ok().is_some_and(|path| {
                                path.components()
                                    .any(|part| part.as_os_str() == "templates")
                            })) =>
                {
                    ("django", "htmldjango")
                }
                "html" | "htm" => ("html", "html"),
                "css" => ("css", "css"),
                "scss" => ("sass", "scss"),
                "sass" => ("sass", "sass"),
                "less" => ("css", "less"),
                "json" | "jsonc" => ("json", extension.as_str()),
                "yaml" | "yml" => ("yaml", "yaml"),
                "toml" => ("toml", "toml"),
                "xml" | "xhtml" | "xsd" | "svg" | "dtd" => ("xml", "xml"),
                "xsl" | "xslt" | "xpath" => ("xslt", "xsl"),
                "md" | "markdown" | "mdx" => ("markdown", "markdown"),
                "sh" | "bash" | "zsh" => ("shell", "shellscript"),
                "sql" => ("sql", "sql"),
                "graphql" | "gql" => ("graphql", "graphql"),
                "c" => ("clangd", "c"),
                "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => ("clangd", "cpp"),
                "dart" => ("dart", "dart"),
                "coffee" | "litcoffee" => ("coffeescript", "coffeescript"),
                "styl" | "stylus" => ("stylus", "stylus"),
                "jinja" | "jinja2" | "j2" => ("jinja", "jinja"),
                "liquid" => ("liquid", "liquid"),
                "haml" => ("haml", "haml"),
                "slim" => ("slim", "slim"),
                "pt" => ("chameleon", "chameleon"),
                "pug" | "jade" => ("pug", "jade"),
                _ => match path.file_name().and_then(|name| name.to_str()) {
                    Some(".bashrc" | ".zshrc" | ".profile" | ".bash_profile") => {
                        ("shell", "shellscript")
                    }
                    Some("Dockerfile" | "Containerfile") => ("dockerfile", "dockerfile"),
                    _ => return None,
                },
            }
        };
        let id = self
            .servers
            .get(key)
            .and_then(|server| server.language_id.clone())
            .unwrap_or_else(|| id.into());
        Some(Language {
            key: key.into(),
            id,
        })
    }

    pub fn has_override(&self, key: &str) -> bool {
        self.servers.contains_key(key)
    }

    pub(super) fn server(
        &self,
        key: &str,
        root: &Path,
        installed: Option<&Installed>,
        installed_vue: Option<&Installed>,
    ) -> Server {
        if let Some(server) = self.servers.get(key) {
            return server.clone();
        }
        let args: &[&str] = match key {
            "rust" => &["rust-analyzer"],
            "python" => &["pyright-langserver", "--stdio"],
            "typescript" => &["typescript-language-server", "--stdio"],
            "vue" => &["vue-language-server", "--stdio"],
            "svelte" => &["svelteserver", "--stdio"],
            "astro" => &["astro-ls", "--stdio"],
            "angular" => &["ngserver", "--stdio"],
            "django" => &["djls", "serve"],
            "html" => &["vscode-html-language-server", "--stdio"],
            "css" => &["vscode-css-language-server", "--stdio"],
            "sass" => &["some-sass-language-server", "--stdio"],
            "json" => &["vscode-json-language-server", "--stdio"],
            "yaml" => &["yaml-language-server", "--stdio"],
            "toml" => &["taplo", "lsp", "stdio"],
            "xml" => &["lemminx"],
            "markdown" => &["marksman", "server"],
            "shell" => &["bash-language-server", "start"],
            "sql" => &["sql-language-server", "up", "--method", "stdio"],
            "graphql" => &["graphql-lsp", "server", "-m", "stream"],
            "clangd" => &["clangd"],
            "dart" => &["dart", "language-server", "--protocol=lsp"],
            "coffeescript" => &["coffeesense-language-server", "--stdio"],
            "stylus" => &["stylus-language-server", "--stdio"],
            "jinja" => &["jinja-lsp"],
            "pug" => &["pug-lsp"],
            "liquid" => &["theme-check-language-server"],
            "dockerfile" => &["docker-langserver", "--stdio"],
            _ => &[],
        };
        let mut server = Server {
            command: args.iter().map(|arg| (*arg).into()).collect(),
            ..Server::default()
        };
        if let Some(installed) = installed {
            if let Installed::Jar(path) = installed {
                server.command = vec![
                    "java".into(),
                    "-jar".into(),
                    path.to_string_lossy().into_owned(),
                ];
            } else if key == "liquid" {
                if let Some(shopify) = installed.program("shopify") {
                    server.command = vec![
                        shopify.to_string_lossy().into_owned(),
                        "theme".into(),
                        "language-server".into(),
                    ];
                }
            } else if let Some(program) = server.command.first_mut()
                && let Some(path) = installed.program(program)
            {
                *program = path.to_string_lossy().into_owned();
            }
        }
        match key {
            "rust" => {
                // Keep Rust's own file watcher out of unrelated dependency trees in mixed workspaces.
                server.initialization_options =
                    json!({"files":{"exclude":["node_modules",".venv"]}});
            }
            "css" => {
                server.initialization_options = json!({"provideFormatter": true});
                // The bundled CSS server expects a configuration object for each language.
                server.settings = json!({"css": {}, "less": {}});
            }
            "python" => {
                if let Some(python) = crate::python::local_interpreter(root) {
                    server.set_python_interpreter(&python);
                }
            }
            "typescript" => {
                server.initialization_options = json!({"hostInfo": "Sill", "disableAutomaticTypingAcquisition": true, "preferences": {
                    "includeInlayParameterNameHints": "all",
                    "includeInlayVariableTypeHints": true,
                    "includeCompletionsForModuleExports": true
                }});
                let managed_vue =
                    installed_vue.and_then(|install| install.program("vue-language-server"));
                let vue_program = match self.servers.get("vue") {
                    Some(server) => server.command.first().map(String::as_str),
                    None => managed_vue
                        .as_deref()
                        .and_then(Path::to_str)
                        .or(Some("vue-language-server")),
                };
                if let Some(plugin) = vue_program
                    .and_then(npm_modules)
                    .map(|modules| modules.join("@vue/language-server"))
                    .filter(|path| path.is_dir())
                {
                    server.initialization_options["plugins"] = json!([{
                        "name": "@vue/typescript-plugin", "location": plugin,
                        "languages": ["vue"]
                    }]);
                }
                if let Some(tsserver) = typescript_sdk(root, &server.command[0])
                    .or_else(|| vue_program.and_then(|program| typescript_sdk(root, program)))
                    .map(|sdk| sdk.join("tsserver.js"))
                    .filter(|file| file.is_file())
                {
                    server.initialization_options["tsserver"] = json!({"fallbackPath": tsserver});
                }
            }
            "vue" => {
                if let Some(tsdk) = typescript_sdk(root, &server.command[0])
                    .or_else(|| typescript_sdk(root, "typescript-language-server"))
                {
                    server.command.push(format!("--tsdk={}", tsdk.display()));
                    server.initialization_options = json!({"typescript": {"tsdk": tsdk}});
                }
            }
            "astro" => {
                if let Some(tsdk) = typescript_sdk(root, &server.command[0]) {
                    server.initialization_options = json!({"typescript": {"tsdk": tsdk}});
                }
            }
            "angular" => {
                let mut locations = vec![root.join("node_modules")];
                if let Some(global) = npm_modules(&server.command[0]) {
                    locations.push(global);
                }
                let locations = locations
                    .iter()
                    .map(|path| path.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(",");
                server.command.extend([
                    "--tsProbeLocations".into(),
                    locations.clone(),
                    "--ngProbeLocations".into(),
                    locations,
                ]);
            }
            _ => {}
        }
        server
    }
}

pub fn command(program: &str) -> Command {
    #[cfg(target_os = "macos")]
    let command = {
        let mut command = Command::new(program);
        crate::runner::add_macos_tool_paths(&mut command);
        if let Some(path) = macos_node_fallback_path() {
            command.env("PATH", path);
        }
        command
    };
    #[cfg(windows)]
    let command = Command::new(windows_command(program));
    #[cfg(not(any(target_os = "macos", windows)))]
    let command = Command::new(program);
    command
}

#[cfg(windows)]
fn windows_command(program: &str) -> PathBuf {
    let path = PathBuf::from(program);
    if path.components().count() != 1 || path.extension().is_some() {
        return path;
    }
    let Some(search) = std::env::var_os("PATH") else {
        return path;
    };
    std::env::split_paths(&search)
        .filter(|directory| directory.is_absolute())
        .flat_map(|directory| {
            [
                directory.join(&path).with_extension("exe"),
                directory.join(&path).with_extension("cmd"),
            ]
        })
        .find(|candidate| candidate.is_file())
        .unwrap_or(path)
}

#[cfg(target_os = "macos")]
pub(crate) fn macos_node_fallback_path() -> Option<&'static std::ffi::OsStr> {
    use std::{env, sync::OnceLock};

    static PATH: OnceLock<Option<std::ffi::OsString>> = OnceLock::new();
    PATH.get_or_init(|| {
        let current = crate::runner::macos_tool_path()?;
        let mut paths: Vec<_> = env::split_paths(&current).collect();
        if paths.iter().any(|path| path.join("node").is_file()) {
            return None;
        }
        let home = dirs::home_dir()?;
        let nvm = env::var_os("NVM_DIR").map_or_else(|| home.join(".nvm"), PathBuf::from);
        let version = std::fs::read_dir(nvm.join("versions/node"))
            .ok()?
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let version = entry.file_name();
                let mut parts = version.to_str()?.strip_prefix('v')?.split('.');
                let version = (
                    parts.next()?.parse::<u32>().ok()?,
                    parts.next()?.parse::<u32>().ok()?,
                    parts.next()?.parse::<u32>().ok()?,
                );
                let bin = entry.path().join("bin");
                (bin.join("node").is_file() && bin.join("npm").is_file()).then_some((version, bin))
            })
            .max_by_key(|(version, _)| *version)?;
        paths.push(version.1);
        env::join_paths(paths).ok()
    })
    .as_deref()
}

pub(crate) fn npm_modules(program: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let resolved = windows_command(program);
    #[cfg(windows)]
    let executable = resolved.as_path();
    #[cfg(not(windows))]
    let executable = Path::new(program);
    if executable.is_absolute() {
        return npm_modules_for_executable(executable);
    }
    let command = command(program);
    let path = command
        .get_envs()
        .find_map(|(name, value)| (name == "PATH").then_some(value).flatten())
        .map(ToOwned::to_owned)
        .or_else(|| std::env::var_os("PATH"))?;
    std::env::split_paths(&path)
        .filter(|path| path.is_absolute())
        .find_map(|directory| npm_modules_for_executable(&directory.join(program)))
}

fn npm_modules_for_executable(executable: &Path) -> Option<PathBuf> {
    let resolved = executable.canonicalize().ok()?;
    if !resolved.is_file() {
        return None;
    }
    if let Some(modules) = resolved.ancestors().find(|ancestor| {
        ancestor
            .file_name()
            .is_some_and(|name| name == "node_modules")
    }) {
        return Some(modules.into());
    }
    let directory = executable.parent()?;
    [
        directory.join("../lib/node_modules"),
        directory.join("node_modules"),
    ]
    .into_iter()
    .find_map(|modules| modules.canonicalize().ok().filter(|path| path.is_dir()))
}

fn typescript_sdk(root: &Path, executable: &str) -> Option<PathBuf> {
    let local = root.join("node_modules/typescript/lib");
    if local.join("typescript.js").is_file() {
        return Some(local);
    }
    let global = npm_modules(executable)?.join("typescript/lib");
    global.join("typescript.js").is_file().then_some(global)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    #[test]
    fn configured_vue_installation_supplies_typescript_plugin_and_fallback_sdk() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let vue = root.join("tools/node_modules/@vue/language-server");
        let executable = vue.join("bin/vue-language-server");
        let sdk = root.join("tools/node_modules/typescript/lib");
        fs::create_dir_all(executable.parent().unwrap())?;
        fs::write(&executable, "")?;
        fs::create_dir_all(&sdk)?;
        fs::write(sdk.join("typescript.js"), "")?;
        fs::write(sdk.join("tsserver.js"), "")?;
        let mut settings = Settings::default();
        settings.servers.insert(
            "vue".into(),
            Server {
                command: vec![executable.to_str().unwrap().into(), "--stdio".into()],
                ..Server::default()
            },
        );
        let options = settings
            .server("typescript", &root, None, None)
            .initialization_options;
        assert_eq!(options["plugins"][0]["location"], json!(vue));
        assert_eq!(options["plugins"][0]["languages"], json!(["vue"]));
        assert_eq!(
            typescript_sdk(&root, executable.to_str().unwrap()),
            Some(sdk)
        );
        Ok(())
    }
}
