use std::{fs, path::PathBuf, process::Command};

use super::*;

fn source(root: &Path, file: &str, text: &str, marker: &str) -> Source {
    let point = text
        .find(marker)
        .unwrap_or_else(|| panic!("Missing fixture marker {marker}"));
    Source {
        root: root.to_owned(),
        path: root.join(file),
        text: text.to_owned(),
        selection: point..point,
    }
}

fn generated(action: Action, source: &Source) -> Result<String, String> {
    plan(action, source, &Inputs::default(), &AtomicBool::new(false)).map(|result| result.text)
}

fn check_rust(text: &str) {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("generated.rs");
    let output = dir.path().join(if cfg!(windows) {
        "generated.exe"
    } else {
        "generated"
    });
    fs::write(&input, text).unwrap();
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let compile = Command::new(rustc)
        .arg("--edition=2024")
        .arg(&input)
        .arg("-o")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "Generated Rust did not compile. {}\n{text}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let execution = Command::new(output).output().unwrap();
    assert!(
        execution.status.success(),
        "Generated Rust did not run. {}",
        String::from_utf8_lossy(&execution.stderr)
    );
}

#[test]
fn rust_constructor_and_accessors_preserve_generics_and_raw_names() {
    let root = PathBuf::from("/");
    let mut text = r#"
struct Packet<'a, T: AsRef<str> = String, const N: usize = 2>
where T: Clone
{
    label: &'a str,
    r#type: T,
    bytes: [u8; N],
} // Keep this comment on the record.

fn main() {
    let mut packet = Packet::new("primary", String::from("old"), [2, 4]);
    packet.set_type(String::from("active"));
    assert_eq!(packet.r#type(), "active");
    assert_eq!(packet.label, "primary");
    assert_eq!(packet.bytes, [2, 4]);
}
"#
    .to_owned();
    for (action, marker) in [
        (Action::Constructor, "struct Packet"),
        (Action::Getter, "r#type:"),
        (Action::Setter, "r#type:"),
    ] {
        text = generated(action, &source(&root, "packet.rs", &text, marker)).unwrap();
    }
    assert!(
        text.contains("impl<'a, T: AsRef<str>, const N: usize> Packet<'a, T, N> where T: Clone")
    );
    assert!(text.contains("fn r#type(&self) -> &T"));
    assert!(text.contains("} // Keep this comment on the record.\n\nimpl"));

    check_rust(&text);
}

#[test]
fn rust_generates_delegate_methods_to_its_concrete_field() {
    let root = PathBuf::from("/");
    let text = r#"
mod client {
    struct Engine { mileage: usize }
    impl Engine {
        fn read(&self) -> usize { self.mileage }
        fn update(&mut self, value: usize) { self.mileage += value; }
        fn consume(self) {}
    }
    struct Car { engine: Engine }
    pub fn exercise() {
        let mut car = Car { engine: Engine { mileage: 1 } };
        car.update(4);
        assert_eq!(car.read(), 5);
    }
}
fn main() { client::exercise(); }
"#;
    let result = generated(
        Action::DelegateMethods,
        &source(&root, "car.rs", text, "engine: Engine"),
    )
    .unwrap();
    assert!(result.contains("self.engine.read()"));
    assert!(result.contains("self.engine.update(value)"));
    assert_eq!(result.matches("fn consume").count(), 1);
    check_rust(&result);
}

#[test]
fn rust_generation_refuses_duplicates_and_packed_borrows() {
    let root = PathBuf::from("/");
    let duplicate =
        "struct Holder { data: u8 } impl Holder { fn new(data: u8) -> Self { Self { data } } }";
    assert!(
        generated(
            Action::Constructor,
            &source(&root, "holder.rs", duplicate, "Holder")
        )
        .unwrap_err()
        .contains("already")
    );
    let packed = "#[repr(packed)] struct Holder { data: u8 }";
    assert!(
        generated(Action::Getter, &source(&root, "holder.rs", packed, "data:"))
            .unwrap_err()
            .contains("packed")
    );
}

#[test]
#[ignore = "requires Node.js and the project TypeScript package (or NODE_PATH)"]
fn javascript_generates_and_runs_constructor_accessors_and_delegates() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let mut text = r#"
class Engine {
  apply(...parts) { return parts.join("-"); }
}
class Vehicle {
  name;
  #code = "initial";
  engine = new Engine();
}
const actual = new Vehicle("car");
if (actual.getCode() !== "initial") throw Error("initializer lost");
actual.setCode("changed");
if (actual.getCode() !== "changed") throw Error("setter did not update field");
if (actual.apply("code", actual.name) !== "code-car") throw Error("forwarding failed");
"#
    .to_owned();
    for (action, marker) in [
        (Action::Constructor, "class Vehicle"),
        (Action::GetterAndSetter, "#code"),
        (Action::DelegateMethods, "engine ="),
    ] {
        text = generated(action, &source(&root, "vehicle.js", &text, marker)).unwrap();
    }
    let path = root.join("main.cjs");
    fs::write(&path, text).unwrap();
    let mut node = Command::new("node");
    #[cfg(target_os = "macos")]
    crate::runner::add_macos_tool_paths(&mut node);
    let output = node.arg(path).current_dir(&root).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "requires Node.js and the project TypeScript package (or NODE_PATH)"]
fn typescript_implements_imported_interfaces_and_abstract_members_under_strict_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true}}"#,
    )
    .unwrap();
    fs::write(
        root.join("rule.ts"),
        "export interface Rule<T> { value: T; evaluate(value: T): boolean; }",
    )
    .unwrap();
    let text = concat!(
        "import { Rule } from './rule';\n",
        "abstract class Base { abstract close(): void; }\n",
        "class First extends Base implements Rule<string> {}\n",
        "class Other implements Rule<string> {}\n"
    );
    let result = generated(
        Action::ImplementMembers,
        &source(&root, "main.ts", text, "First"),
    )
    .unwrap();
    assert!(result.contains("value!: string"));
    assert!(result.contains("evaluate(value: string): boolean"));
    assert!(result.contains("close(): void"));
    assert!(result.contains("class Other implements Rule<string> {}"));
}

#[test]
#[ignore = "requires Node.js and the project TypeScript package (or NODE_PATH)"]
fn typescript_delegates_instantiated_types_and_refuses_a_readonly_setter() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let text = concat!(
        "class Engine<T> { read(input: T) { return input; } }\n",
        "class City {\n",
        "  readonly title = 'Capital';\n",
        "  #engine = new Engine<string>();\n",
        "}\n"
    );
    let result = generated(
        Action::DelegateMethods,
        &source(&root, "city.ts", text, "#engine"),
    )
    .unwrap();
    assert!(result.contains("read(input: string)"));
    assert!(result.contains("return this.#engine.read(input)"));
    assert!(
        generated(Action::Setter, &source(&root, "city.ts", text, "title"))
            .unwrap_err()
            .contains("read-only")
    );
}
