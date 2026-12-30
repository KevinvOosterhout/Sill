use regex::Regex;
use std::{path::Path, sync::LazyLock};

static CONSTRUCTORS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[\t ]*([a-zA-Z_]\w*)(?:[\t ]*:[^=\n]+)?[\t ]*=[\t ]*(?:\w+\.)?(Sanic|Flask|FastAPI|Blueprint|APIRouter)[\t ]*\(")
        .expect("valid Python constructor pattern")
});
static ROUTES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^[\t ]*@([a-zA-Z_]\w*)\.(route|get|post|put|patch|delete|options|head|websocket)\(\s*["'](/[^"'\r\n]*)["']([^)]*)\)"#)
        .expect("valid Python route pattern")
});
static METHODS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"methods\s*=\s*[\[(]([^\])]+)"#).expect("valid HTTP methods pattern")
});
static METHOD_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"["']([a-zA-Z]+)["']"#).expect("valid HTTP method pattern"));
static FACTORY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^def[\t ]+(create_app|make_app)[\t ]*\([\t ]*\)[^\n]*:\r?\n")
        .expect("valid application factory pattern")
});

#[derive(Clone, Copy, PartialEq, Eq)]
enum Framework {
    Sanic,
    Flask,
    FastApi,
}

impl Framework {
    fn new(name: &str) -> Option<Self> {
        match name {
            "Sanic" => Some(Self::Sanic),
            "Flask" => Some(Self::Flask),
            "FastAPI" => Some(Self::FastApi),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Sanic => "Sanic",
            Self::Flask => "Flask",
            Self::FastApi => "FastAPI",
        }
    }

    fn arguments(self, target: String, factory: bool) -> Vec<String> {
        let prefix: &[&str] = match self {
            Self::Sanic => &["-u", "-m", "sanic"],
            Self::Flask => &["-u", "-m", "flask", "--app"],
            Self::FastApi => &["-u", "-m", "uvicorn"],
        };
        let mut args: Vec<_> = prefix.iter().map(|arg| (*arg).into()).collect();
        args.push(target);
        if self == Self::Flask {
            args.push("run".into());
        } else if factory {
            args.push("--factory".into());
        }
        args.extend(["--host".into(), "127.0.0.1".into()]);
        args
    }
}

pub(crate) fn configurations(path: &Path, text: &str) -> Vec<(String, Vec<String>)> {
    if !text.contains("Sanic") && !text.contains("FastAPI") && !text.contains("Flask") {
        return Vec::new();
    }
    let offsets = crate::test_discovery::python_statement_offsets(text);
    let module_path = if path.file_name().is_some_and(|name| name == "__init__.py") {
        path.parent().unwrap_or(path).to_owned()
    } else {
        path.with_extension("")
    };
    let Some(module) = module_path
        .to_str()
        .map(|path| path.replace(['/', '\\'], "."))
    else {
        return Vec::new();
    };
    if !module.split('.').all(|segment| {
        segment.starts_with(|character: char| character == '_' || character.is_alphabetic())
            && segment
                .chars()
                .all(|character| character == '_' || character.is_alphanumeric())
    }) {
        return Vec::new();
    }
    CONSTRUCTORS
        .captures_iter(text)
        .filter_map(|capture| {
            let assignment = capture.get(0)?;
            offsets.binary_search(&assignment.start()).ok()?;
            let framework = Framework::new(&capture[2])?;
            let factory = if assignment.as_str().starts_with([' ', '\t']) {
                // In a conventional factory, prefer the function import target.
                let leading = &text[..assignment.start()];
                let factory = FACTORY
                    .captures_iter(leading)
                    .filter(|factory| {
                        factory
                            .get(0)
                            .is_some_and(|matched| offsets.binary_search(&matched.start()).is_ok())
                    })
                    .last()?;
                let body = &text[factory.get(0)?.end()..assignment.start()];
                if body
                    .lines()
                    .any(|line| !line.trim().is_empty() && !line.starts_with([' ', '\t']))
                {
                    return None;
                }
                Some(factory.get(1)?.as_str())
            } else {
                None
            };
            let name = factory.unwrap_or(&capture[1]);
            let target = format!("{module}:{name}");
            let label = format!("{} · {target}", framework.name());
            Some((label, framework.arguments(target, factory.is_some())))
        })
        .take(8)
        .collect()
}

pub(crate) fn routes(text: &str) -> impl Iterator<Item = (usize, String)> + '_ {
    let offsets = if text.contains('@') {
        crate::test_discovery::python_statement_offsets(text)
    } else {
        Vec::new()
    };
    let receivers: Vec<_> = CONSTRUCTORS
        .captures_iter(text)
        .filter_map(|capture| {
            offsets.binary_search(&capture.get(0)?.start()).ok()?;
            Some(capture.get(1)?.as_str())
        })
        .take(128)
        .collect();
    let mut row = 0;
    let mut last = 0;
    ROUTES.captures_iter(text).filter_map(move |capture| {
        let first = capture.get(0)?.start();
        if offsets.binary_search(&first).is_err() || !receivers.contains(&&capture[1]) {
            return None;
        }
        let method = &capture[2];
        let methods = if method == "route" {
            METHODS.captures(&capture[4]).map_or_else(
                || "GET".into(),
                |methods| {
                    METHOD_NAME
                        .captures_iter(&methods[1])
                        .map(|name| name[1].to_ascii_uppercase())
                        .collect::<Vec<_>>()
                        .join(", ")
                },
            )
        } else {
            method.to_ascii_uppercase()
        };
        row += text[last..first]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count();
        last = first;
        Some((row, format!("{methods} {}", &capture[3])))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanic_configuration_and_routes_keep_the_application_target() {
        let text = "from sanic import Sanic\napp = Sanic('example')\n\n@app.route('/items', methods=['POST', 'PUT'])\nasync def items(request): pass\n";
        let configs = configurations(Path::new("service/main.py"), text);
        assert_eq!(configs[0].0, "Sanic · service.main:app");
        assert_eq!(
            configs[0].1,
            [
                "-u",
                "-m",
                "sanic",
                "service.main:app",
                "--host",
                "127.0.0.1"
            ]
        );
        assert_eq!(
            routes(text).collect::<Vec<_>>(),
            [(3, "POST, PUT /items".into())]
        );
    }

    #[test]
    fn sanic_factory_passes_the_factory_option() {
        let text = "from sanic import Sanic\ndef create_app():\n    app = Sanic('example')\n    return app\n";
        let configs = configurations(Path::new("server.py"), text);
        assert_eq!(&configs[0].1[3..5], ["server:create_app", "--factory"]);
    }

    #[test]
    #[ignore = "requires Sanic and local loopback access"]
    fn real_sanic_runs_the_project_configuration_and_serves_a_route() -> std::io::Result<()> {
        use std::{
            io::{Read, Write},
            net::{TcpListener, TcpStream},
            time::{Duration, Instant},
        };
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        std::fs::write(
            root.join("server.py"),
            "from sanic import Sanic, text\napp = Sanic('fixture')\n@app.get('/hello')\nasync def hello(request): return text('hello from Sill')\n",
        )?;
        let project = crate::project::Project::open(&root)?;
        let mut config = project
            .configs
            .into_iter()
            .find(|config| config.name == "Sanic · server:app")
            .expect("discovered Sanic configuration");
        config.program = std::env::var("SILL_PYTEST_PYTHON").unwrap_or_else(|_| "python3".into());
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        drop(listener);
        config.args.extend([
            "--single-process".into(),
            "--port".into(),
            address.port().to_string(),
        ]);
        let mut runner = crate::runner::Runner::default();
        runner.start(&root, &config)?;
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut socket = loop {
            if let Ok(socket) = TcpStream::connect_timeout(&address, Duration::from_millis(100)) {
                break socket;
            }
            runner.poll();
            assert!(
                runner.is_running() && Instant::now() < deadline,
                "{}",
                runner.output()
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        socket.write_all(b"GET /hello HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
        let mut response = String::new();
        socket.read_to_string(&mut response)?;
        assert!(
            response.starts_with("HTTP/1.1 200") && response.ends_with("hello from Sill"),
            "{response}"
        );
        runner.stop();
        Ok(())
    }
}
