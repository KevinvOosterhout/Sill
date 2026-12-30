use serde_json::Value;

/// Specific transformations exposed by cooperating language servers.
#[derive(Clone, Copy)]
pub(crate) enum Assist {
    ImplementMethods,
    OverrideMethods,
    IntroduceVariable,
    IntroduceConstant,
    ExtractMethod,
    ExtractEnumVariant,
    ExtractTrait,
    ExtractModule,
    ExtractTypeAlias,
    Inline,
    ParameterObject,
    IntroduceParameter,
    ExtractInterface,
    ExtractSuperclass,
    ExtractVueComponent,
    ChangeSignature,
    PullMembersUp,
    PushMembersDown,
    InvertBoolean,
    SafeDelete,
    PromoteModule,
    DowngradeModule,
    NamedFields,
    TupleFields,
    Cleanup,
    SilentCleanup,
}

impl Assist {
    pub(super) fn requested_kind(self) -> Option<&'static str> {
        matches!(self, Self::Cleanup | Self::SilentCleanup).then_some("source.fixAll")
    }

    pub(super) fn matches(self, server: &str, action: &Value) -> bool {
        let kind = action["kind"].as_str().unwrap_or_default();
        let kind_is = |parent: &str| {
            kind == parent
                || kind
                    .strip_prefix(parent)
                    .is_some_and(|suffix| suffix.starts_with('.'))
        };
        let title = action["title"].as_str().unwrap_or_default();
        let title_is =
            |titles: &[&str]| titles.iter().any(|known| title.eq_ignore_ascii_case(known));
        let rust_id = (server == "rust")
            .then(|| action["data"]["id"].as_str())
            .flatten()
            .and_then(|id| id.split(':').next());
        let rust = |id: &str, titles: &[&str]| {
            server == "rust" && (rust_id == Some(id) || rust_id.is_none() && title_is(titles))
        };
        let python_title = |prefix: &str| {
            matches!(server, "python" | "pyrefly")
                && kind_is("refactor")
                && title
                    .get(..prefix.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
                && title
                    .get(prefix.len()..)
                    .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with([' ', ':', '…']))
        };
        let move_member = |direction: &str, suffix: &str| {
            matches!(server, "python" | "pyrefly")
                && kind_is("refactor")
                && title
                    .strip_prefix(direction)
                    .is_some_and(|target| target.contains(suffix))
        };
        match self {
            Self::ImplementMethods => {
                rust("add_impl_missing_members", &["Implement missing members"])
                    || title_is(&["Implement interface", "Implement inherited abstract class"])
            }
            Self::OverrideMethods => {
                rust("add_impl_default_members", &["Implement default members"])
                    || title_is(&["Override methods"])
            }
            Self::IntroduceVariable => {
                rust("extract_variable", &["Extract into variable"])
                    || kind_is("refactor.extract.variable")
                    || title_is(&["Extract local variable", "Introduce variable"])
            }
            Self::IntroduceConstant => {
                rust("extract_constant", &["Extract into constant"])
                    || kind_is("refactor.extract.constant")
                    || title_is(&["Introduce constant"])
            }
            Self::ExtractMethod => {
                rust("extract_function", &["Extract into function"])
                    || kind_is("refactor.extract.function")
                    || kind_is("refactor.extract.method")
                    || title_is(&["Extract method", "Extract function"])
            }
            Self::ExtractEnumVariant => rust(
                "extract_struct_from_enum_variant",
                &["Extract struct from enum variant"],
            ),
            Self::ExtractTrait => rust("generate_trait_from_impl", &["Generate trait from impl"]),
            Self::ExtractModule => {
                rust("extract_module", &["Extract module", "Extract into module"])
            }
            Self::ExtractTypeAlias => {
                rust(
                    "extract_type_alias",
                    &["Extract type alias", "Extract into type alias"],
                ) || kind_is("refactor.extract.type")
                    || title_is(&["Extract to type alias", "Extract type alias"])
            }
            Self::Inline => {
                kind_is("refactor.inline")
                    || rust("inline_local_variable", &["Inline local variable"])
                    || rust("inline_call", &["Inline function"])
                    || rust("inline_macro", &["Inline macro"])
            }
            Self::ParameterObject => {
                kind_is("refactor.rewrite.parameters.toDestructured")
                    || title_is(&["Convert parameters to destructured object"])
            }
            Self::IntroduceParameter => {
                python_title("Introduce parameter") || python_title("Introduce new parameter")
            }
            Self::ExtractInterface => {
                kind_is("refactor.extract.interface") || title_is(&["Extract to interface"])
            }
            Self::ExtractSuperclass => python_title("Extract superclass"),
            Self::ExtractVueComponent => server == "vue" && kind == "refactor.move.newFile.dumb",
            Self::ChangeSignature => {
                kind_is("refactor.rewrite.changeSignature")
                    || kind_is("refactor") && title_is(&["Change signature", "Change signature…"])
                    || rust("remove_unused_param", &["Remove unused parameter"])
                    || python_title("Change signature")
                    || python_title("Remove parameter") && title.ends_with('`')
                    || python_title("Move parameter")
                        && (title.ends_with("` left") || title.ends_with("` right"))
            }
            Self::PullMembersUp => {
                move_member("Pull `", "` up to ") || python_title("Pull members up")
            }
            Self::PushMembersDown => {
                move_member("Push `", "` down to ") || python_title("Push members down")
            }
            Self::InvertBoolean => python_title("Invert boolean"),
            Self::SafeDelete => {
                rust("remove_unused_param", &["Remove unused parameter"])
                    || kind_is("refactor.safeDelete")
                    || kind_is("refactor") && title_is(&["Safe delete", "Safe delete…"])
                    || python_title("Safe delete")
            }
            Self::PromoteModule => rust("move_to_mod_rs", &["Move to mod.rs"]),
            Self::DowngradeModule => rust("move_from_mod_rs", &["Move from mod.rs"]),
            Self::NamedFields => rust(
                "convert_tuple_struct_to_named_struct",
                &[
                    "Convert tuple struct to named struct",
                    "Convert tuple variant to named variant",
                ],
            ),
            Self::TupleFields => rust(
                "convert_named_struct_to_tuple_struct",
                &[
                    "Convert named struct to tuple struct",
                    "Convert named variant to tuple variant",
                ],
            ),
            Self::Cleanup | Self::SilentCleanup => kind_is("source.fixAll"),
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::ImplementMethods => "Implement methods",
            Self::OverrideMethods => "Override methods",
            Self::IntroduceVariable => "Introduce variable",
            Self::IntroduceConstant => "Introduce constant",
            Self::ExtractMethod => "Extract method",
            Self::ExtractEnumVariant => "Extract enum variant",
            Self::ExtractTrait => "Extract trait",
            Self::ExtractModule => "Extract module",
            Self::ExtractTypeAlias => "Extract type alias",
            Self::Inline => "Inline",
            Self::ParameterObject => "Introduce parameter object",
            Self::IntroduceParameter => "Introduce parameter",
            Self::ExtractInterface => "Extract interface",
            Self::ExtractSuperclass => "Extract superclass",
            Self::ExtractVueComponent => "Extract Vue component",
            Self::ChangeSignature => "Change signature",
            Self::PullMembersUp => "Pull members up",
            Self::PushMembersDown => "Push members down",
            Self::InvertBoolean => "Invert boolean",
            Self::SafeDelete => "Safe delete",
            Self::PromoteModule => "Promote module to directory",
            Self::DowngradeModule => "Downgrade module to file",
            Self::NamedFields => "Convert to named fields",
            Self::TupleFields => "Convert to tuple",
            Self::Cleanup => "Code cleanup",
            Self::SilentCleanup => "Silent code cleanup",
        }
    }

    pub(super) fn supports_server(self, server: &str) -> bool {
        match self {
            Self::ExtractEnumVariant
            | Self::ExtractTrait
            | Self::ExtractModule
            | Self::PromoteModule
            | Self::DowngradeModule
            | Self::NamedFields
            | Self::TupleFields => server == "rust",
            Self::IntroduceParameter
            | Self::ExtractSuperclass
            | Self::PullMembersUp
            | Self::PushMembersDown
            | Self::InvertBoolean => matches!(server, "python" | "pyrefly"),
            Self::SafeDelete | Self::ChangeSignature => {
                matches!(server, "rust" | "python" | "pyrefly" | "typescript" | "vue")
            }
            Self::ExtractVueComponent => server == "vue",
            _ => true,
        }
    }

    pub(super) fn silent(self) -> bool {
        matches!(self, Self::SilentCleanup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selects_only_the_requested_transformation() {
        let extraction = json!({"kind": "refactor.extract.constant", "title":"Extract to constant in enclosing scope"});
        assert!(Assist::IntroduceConstant.matches("typescript", &extraction));
        assert!(!Assist::IntroduceVariable.matches("typescript", &extraction));
        let trait_extraction = json!({"data":{"id":"generate_trait_from_impl:refactor:1:"}});
        assert!(Assist::ExtractTrait.matches("rust", &trait_extraction));
        assert!(!Assist::ExtractTrait.matches("typescript", &trait_extraction));
        assert!(!Assist::Cleanup.matches("rust", &json!({"kind":"source.fixAllSomething"})));
        assert!(Assist::Cleanup.matches("eslint", &json!({"kind":"source.fixAll.eslint"})));
    }

    #[test]
    fn selects_provider_specific_refactors() {
        let pull = json!({"kind": "refactor.move", "title": "Pull `foo` up to `Base`"});
        let push = json!({"kind": "refactor.move", "title": "Push `foo` down to all subclasses"});
        assert!(Assist::PullMembersUp.matches("python", &pull));
        assert!(!Assist::PushMembersDown.matches("python", &pull));
        assert!(Assist::PushMembersDown.matches("pyrefly", &push));
        let order = json!({"kind": "refactor.rewrite", "title": "Move parameter `name` right"});
        assert!(Assist::ChangeSignature.matches("python", &order));
        assert!(Assist::ChangeSignature.matches(
            "typescript",
            &json!({"kind":"refactor.rewrite.changeSignature"})
        ));
        assert!(
            !Assist::SafeDelete.matches("typescript", &json!({"kind":"quickfix","title":"Delete"}))
        );
        let superclass =
            json!({"kind": "refactor.extract", "title": "Extract superclass `BaseFoo`"});
        assert!(Assist::ExtractSuperclass.matches("python", &superclass));
        let vue = json!({"kind": "refactor.move.newFile.dumb", "title": "Extract into new dumb component"});
        assert!(Assist::ExtractVueComponent.matches("vue", &vue));
        assert!(!Assist::ExtractVueComponent.matches("typescript", &vue));
    }
}
