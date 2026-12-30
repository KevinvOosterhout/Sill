use std::{collections::BTreeSet, ops::Range};

use syn::{
    Field, Fields, FnArg, GenericParam, Generics, ImplItem, ImplItemFn, Item, ItemImpl, ItemStruct,
    Pat, PathArguments, Type, Visibility,
    ext::IdentExt,
    spanned::Spanned,
    visit::{self, Visit},
};

use super::Action;

pub(super) fn generate(
    action: Action,
    text: &str,
    selection: &Range<usize>,
) -> Result<String, String> {
    let file = syn::parse_file(text)
        .map_err(|error| format!("Fix Rust syntax errors before generating members. {error}"))?;
    let (record, scope) = record_at(&file.items, selection)
        .ok_or("Place the caret in a named Rust struct or its inherent impl.")?;
    let Fields::Named(fields) = &record.fields else {
        return Err("Choose a struct with named fields.".into());
    };
    if conditional(&record.attrs)
        || record.attrs.iter().any(|attr| {
            attr.path().is_ident("repr")
                && attr
                    .meta
                    .require_list()
                    .is_ok_and(|list| list.tokens.to_string().contains("packed"))
        })
    {
        return Err(
            "Choose a struct without conditional declarations or a packed representation.".into(),
        );
    }
    let names = member_names(scope, &record.ident.unraw().to_string())?;
    let field_list: Vec<_> = fields.named.iter().collect();
    let selected: Vec<_> = field_list
        .iter()
        .copied()
        .filter(|field| intersects(&field.span().byte_range(), selection))
        .collect();
    let methods = match action {
        Action::Constructor => constructor(text, &field_list, &names)?,
        Action::Getter | Action::Setter => {
            let chosen = if selected.is_empty() {
                if intersects(&record.span().byte_range(), selection) {
                    &field_list
                } else {
                    return Err("Place the caret on a field or select fields in the struct.".into());
                }
            } else {
                &selected
            };
            accessors(text, chosen, &names, matches!(action, Action::Getter))?
        }
        Action::DelegateMethods => {
            let [field] = selected.as_slice() else {
                return Err("Place the caret on a single delegate field.".into());
            };
            delegate(text, scope, field, &names)?
        }
        _ => return Err("This generation action requires JavaScript or TypeScript.".into()),
    };
    insert_impl(text, record, &methods)
}

fn record_at<'a>(
    scope: &'a [Item],
    selection: &Range<usize>,
) -> Option<(&'a ItemStruct, &'a [Item])> {
    for item in scope {
        if let Item::Mod(module) = item
            && contains(&module.span().byte_range(), selection)
            && let Some((_, children)) = &module.content
        {
            return record_at(children, selection);
        }
        if let Item::Struct(record) = item
            && contains(&record.span().byte_range(), selection)
        {
            return Some((record, scope));
        }
        if let Item::Impl(implementation) = item
            && implementation.trait_.is_none()
            && contains(&implementation.span().byte_range(), selection)
            && let Some(name) = simple_type(&implementation.self_ty)
        {
            return scope.iter().find_map(|candidate| match candidate {
                Item::Struct(record) if record.ident.unraw() == name.unraw() => {
                    Some((record, scope))
                }
                _ => None,
            });
        }
    }
    None
}

fn contains(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

fn intersects(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    if inner.is_empty() {
        outer.start <= inner.start && inner.start <= outer.end
    } else {
        outer.start < inner.end && inner.start < outer.end
    }
}

fn conditional(attrs: &[syn::Attribute]) -> bool {
    attrs
        .iter()
        .any(|attr| attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr"))
}

fn simple_type(ty: &Type) -> Option<&syn::Ident> {
    let Type::Path(path) = ty else { return None };
    if path.qself.is_some() || path.path.leading_colon.is_some() {
        return None;
    }
    let mut segments = path.path.segments.iter();
    let segment = segments.next()?;
    if segments.next().is_some() {
        return None;
    }
    Some(&segment.ident)
}

fn implementation_for<'a>(scope: &'a [Item], name: &'a str) -> impl Iterator<Item = &'a ItemImpl> {
    scope.iter().filter_map(move |item| match item {
        Item::Impl(implementation)
            if implementation.trait_.is_none()
                && simple_type(&implementation.self_ty)
                    .is_some_and(|ident| ident.unraw() == name) =>
        {
            Some(implementation)
        }
        _ => None,
    })
}

fn member_names(scope: &[Item], name: &str) -> Result<BTreeSet<String>, String> {
    let mut names = BTreeSet::new();
    for implementation in implementation_for(scope, name) {
        for item in &implementation.items {
            match item {
                ImplItem::Fn(function) => {
                    names.insert(function.sig.ident.unraw().to_string());
                }
                ImplItem::Const(constant) => {
                    names.insert(constant.ident.unraw().to_string());
                }
                ImplItem::Macro(_) => {
                    return Err("An impl macro may already generate these members. Expand it before editing.".into());
                }
                _ => {}
            }
        }
    }
    Ok(names)
}

struct Method {
    signature: String,
    body: String,
}

fn constructor(
    text: &str,
    fields: &[&Field],
    names: &BTreeSet<String>,
) -> Result<Vec<Method>, String> {
    if names.contains("new") {
        return Err("This struct already defines a member named new.".into());
    }
    let mut args = Vec::new();
    let mut members = Vec::new();
    for field in fields {
        let name = field_name(field)?;
        let ty = &text[field.ty.span().byte_range()];
        args.push(format!("{name}: {ty}"));
        members.push(name.to_string());
    }
    let body = if members.is_empty() {
        "Self {}".into()
    } else {
        format!("Self {{ {} }}", members.join(", "))
    };
    Ok(vec![Method {
        signature: format!("fn new({}) -> Self", args.join(", ")),
        body,
    }])
}

fn field_name(field: &Field) -> Result<&syn::Ident, String> {
    if conditional(&field.attrs) {
        return Err("Choose fields without conditional declarations.".into());
    }
    field
        .ident
        .as_ref()
        .ok_or_else(|| "Choose a named field.".into())
}

fn accessors(
    text: &str,
    fields: &[&Field],
    names: &BTreeSet<String>,
    getter: bool,
) -> Result<Vec<Method>, String> {
    let mut methods = Vec::new();
    for field in fields {
        let field_name = field_name(field)?;
        let name = if getter {
            field_name.to_string()
        } else {
            format!("set_{}", field_name.unraw())
        };
        if names.contains(name.trim_start_matches("r#")) {
            continue;
        }
        let ty = &text[field.ty.span().byte_range()];
        let (signature, body) = if getter {
            (
                format!("fn {name}(&self) -> &{ty}"),
                format!("&self.{field_name}"),
            )
        } else {
            (
                format!("fn {name}(&mut self, {field_name}: {ty})"),
                format!("self.{field_name} = {field_name};"),
            )
        };
        methods.push(Method { signature, body });
    }
    if methods.is_empty() {
        return Err("The selected fields already have these accessors.".into());
    }
    Ok(methods)
}

fn delegate(
    text: &str,
    scope: &[Item],
    field: &Field,
    names: &BTreeSet<String>,
) -> Result<Vec<Method>, String> {
    let field_name = field_name(field)?;
    let Type::Path(path) = &field.ty else {
        return Err("Use a delegate field with a named type defined in this module.".into());
    };
    let type_name = simple_type(&field.ty)
        .ok_or("Use a delegate field with a named type defined in this module.")?;
    if !matches!(path.path.segments[0].arguments, PathArguments::None) {
        return Err("Choose a delegate with a concrete named type without type arguments.".into());
    }
    let mut methods = Vec::new();
    let mut seen = names.clone();
    for implementation in implementation_for(scope, &type_name.unraw().to_string()) {
        if conditional(&implementation.attrs) || !implementation.generics.params.is_empty() {
            continue;
        }
        for item in &implementation.items {
            let ImplItem::Fn(method) = item else { continue };
            let name = method.sig.ident.unraw().to_string();
            if seen.contains(&name) {
                continue;
            }
            if let Some(method) = delegation(text, field_name, method) {
                methods.push(method);
                seen.insert(name);
            }
        }
    }
    if methods.is_empty() {
        return Err("No new methods with a borrowed receiver and simple arguments were found in this delegate’s same-module impls.".into());
    }
    Ok(methods)
}

fn delegation(text: &str, field: &syn::Ident, method: &ImplItemFn) -> Option<Method> {
    let signature = &method.sig;
    let receiver = signature.receiver()?;
    if receiver.reference.is_none()
        || receiver.colon_token.is_some()
        || signature.constness.is_some()
        || signature.unsafety.is_some()
        || signature.abi.is_some()
        || signature.variadic.is_some()
        || !signature.generics.params.is_empty()
        || conditional(&method.attrs)
    {
        return None;
    }
    let mut uses_self_type = SelfType(false);
    uses_self_type.visit_signature(signature);
    if uses_self_type.0 {
        return None;
    }
    let mut arguments = Vec::new();
    for argument in signature.inputs.iter().skip(1) {
        let FnArg::Typed(argument) = argument else {
            return None;
        };
        let Pat::Ident(binding) = argument.pat.as_ref() else {
            return None;
        };
        if binding.by_ref.is_some() || binding.subpat.is_some() || conditional(&argument.attrs) {
            return None;
        }
        arguments.push(binding.ident.to_string());
    }
    let name = &signature.ident;
    let await_suffix = if signature.asyncness.is_some() {
        ".await"
    } else {
        ""
    };
    Some(Method {
        signature: text[signature.span().byte_range()].trim().to_owned(),
        body: format!(
            "self.{field}.{name}({}){await_suffix}",
            arguments.join(", ")
        ),
    })
}

struct SelfType(bool);

impl<'ast> Visit<'ast> for SelfType {
    fn visit_receiver(&mut self, _receiver: &'ast syn::Receiver) {}

    fn visit_path(&mut self, path: &'ast syn::Path) {
        self.0 |= path.segments.iter().any(|segment| segment.ident == "Self");
        visit::visit_path(self, path);
    }
}

fn insert_impl(text: &str, record: &ItemStruct, methods: &[Method]) -> Result<String, String> {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let base_indent = line_indent(text, record.struct_token.span.byte_range().start);
    let unit = match &record.fields {
        Fields::Named(fields) => fields
            .named
            .first()
            .and_then(|field| {
                line_indent(text, field.span().byte_range().start).strip_prefix(base_indent)
            })
            .filter(|indent| !indent.is_empty())
            .unwrap_or("    "),
        _ => "    ",
    };
    let indent = format!("{base_indent}{unit}");
    let body_indent = format!("{indent}{unit}");
    let vis = match &record.vis {
        Visibility::Inherited => String::new(),
        other => format!("{} ", text[other.span().byte_range()].trim()),
    };
    let (declaration, application) = impl_generics(text, &record.generics);
    let constraint = record
        .generics
        .where_clause
        .as_ref()
        .map_or_else(String::new, |clause| {
            format!(" {}", &text[clause.span().byte_range()])
        });
    let marker = after_trailing_comments(text, record.span().byte_range().end);
    let mut generated = format!(
        "{newline}{newline}{base_indent}impl{declaration} {}{application}{constraint} {{{newline}",
        record.ident,
    );
    for (index, method) in methods.iter().enumerate() {
        if index != 0 {
            generated.push_str(newline);
        }
        generated.push_str(&format!(
            "{indent}{vis}{} {{{newline}{body_indent}{}{newline}{indent}}}{newline}",
            method.signature, method.body
        ));
    }
    generated.push_str(&format!("{base_indent}}}"));
    let mut result = text.to_owned();
    result.insert_str(marker, &generated);
    syn::parse_file(&result)
        .map_err(|error| format!("Couldn’t create valid Rust members. {error}"))?;
    Ok(result)
}

fn impl_generics(text: &str, generics: &Generics) -> (String, String) {
    if generics.params.is_empty() {
        return (String::new(), String::new());
    }
    let mut declaration = Vec::new();
    let mut application = Vec::new();
    for param in &generics.params {
        let span = param.span().byte_range();
        let (name, end) = match param {
            GenericParam::Lifetime(param) => (param.lifetime.to_string(), span.end),
            GenericParam::Type(param) => (
                param.ident.to_string(),
                param
                    .eq_token
                    .map_or(span.end, |token| token.span.byte_range().start),
            ),
            GenericParam::Const(param) => (
                param.ident.to_string(),
                param
                    .eq_token
                    .map_or(span.end, |token| token.span.byte_range().start),
            ),
        };
        declaration.push(text[span.start..end].trim_end());
        application.push(name);
    }
    (
        format!("<{}>", declaration.join(", ")),
        format!("<{}>", application.join(", ")),
    )
}

fn after_trailing_comments(text: &str, mut marker: usize) -> usize {
    loop {
        let trailing = &text[marker..];
        let trimmed = trailing.trim_start_matches([' ', '\t']);
        if !trimmed.starts_with("//") && !trimmed.starts_with("/*") {
            return marker;
        }
        let (length, _) = crate::editor::Syntax::Rust.token(trimmed);
        marker += trailing.len() - trimmed.len() + trimmed[..length].trim_end_matches('\r').len();
        if trimmed.starts_with("//") {
            return marker;
        }
    }
}

fn line_indent(text: &str, index: usize) -> &str {
    let prefix = text[..index].rsplit('\n').next().unwrap_or_default();
    let count = prefix
        .bytes()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .count();
    &prefix[..count]
}
