use super::{Inputs, Plan, Source};
use proc_macro2::{Span, TokenStream, TokenTree};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};
use syn::{
    Expr, ExprLit, Field, Fields, Ident, ImplItem, ImplItemFn, Item, ItemImpl, ItemStruct, Lit,
    Member, Pat, Path, Token, Type, Visibility,
    ext::IdentExt,
    punctuated::Punctuated,
    spanned::Spanned,
    visit::{self, Visit},
};

#[derive(Clone, Copy)]
pub(in crate::workspace) enum Action {
    IntroduceField,
    ExtractFields,
    ExtractDelegate,
}

pub(super) fn available(_action: Action, source: &Source) -> bool {
    source.path.extension().is_some_and(|ext| ext == "rs")
}

pub(super) fn plan(action: Action, source: &Source, inputs: &Inputs) -> Result<Plan, String> {
    let syntax = syn::parse_file(&source.text)
        .map_err(|error| format!("Fix Rust syntax errors before refactoring. {error}"))?;
    source
        .text
        .get(source.selection.clone())
        .ok_or("The selection no longer matches the Rust source.")?;
    let name = identifier(&inputs.name)?;
    let owner = match action {
        Action::ExtractFields => selected_record(&syntax, &source.selection)
            .ok_or("Select the named fields of a module-level Rust struct.")?,
        Action::IntroduceField | Action::ExtractDelegate => {
            let item = selected_impl(&syntax, &source.selection)
                .ok_or("Select source inside an inherent impl of a module-level Rust struct.")?;
            let owner = plain_type_name(&item.self_ty)
                .ok_or("This refactoring requires an impl of a named Rust struct.")?;
            syntax
                .items
                .iter()
                .find_map(|item| match item {
                    Item::Struct(item) if item.ident.unraw() == owner.unraw() => Some(item),
                    _ => None,
                })
                .ok_or("Define the struct in the same file as this impl before refactoring.")?
        }
    };
    let (fields, derives) = private_record(owner, &source.text)?;
    let detail = inputs.details.trim();
    let mut edits = Vec::new();
    let change = match action {
        Action::IntroduceField => {
            check_field_name(&name, fields)?;
            if owner
                .attrs
                .iter()
                .filter(|attr| attr.path().is_ident("derive"))
                .any(|attr| {
                    attr.parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)
                        .is_ok_and(|traits| traits.iter().any(|path| path.is_ident("Default")))
                })
            {
                return Err("A derived Default would initialize the field independently of the selected literal. Use an explicit constructor to initialize this struct.".into());
            }
            let method = select_method(
                selected_impl(&syntax, &source.selection).expect("selected inherent impl"),
                &source.selection,
            )
            .ok_or("Select a value inside an instance method.")?;
            if !matches!(
                method.sig.receiver(),
                Some(receiver) if receiver.colon_token.is_none()
            ) {
                return Err("Select a literal in a method with a self receiver.".into());
            }
            let literal = literal_expression(method, &source.selection)
                .ok_or("Select one complete scalar or string literal inside the method body.")?;
            let ty = literal_type(method, &literal, detail)?;
            let value = literal.span().byte_range();
            edits.push(Edit::replace(value.clone(), format!("self.{name}")));
            let definition = format!("{name}: {ty}");
            add_field(&source.text, fields, &definition, &mut edits);
            Rewrite::Add {
                field: name,
                literal: Some(source.text[value].to_owned()),
                type_name: ty,
            }
        }
        Action::ExtractFields => {
            let component = identifier(detail)?;
            check_field_name(&component, fields)?;
            check_type_name(&syntax, &name)?;
            let selected = selected_fields(fields, &source.selection)?;
            let first = selected.first().expect("nonempty selection");
            let last = selected.last().expect("nonempty selection");
            let range = first.span().byte_range().start..last.span().byte_range().end;
            let fields_text = &source.text[range.clone()];
            let indentation = line_indent(&source.text, owner.struct_token.span.byte_range().start);
            let field_indent = line_indent(&source.text, range.start);
            let field_indent = if field_indent.len() > indentation.len() {
                field_indent.to_owned()
            } else {
                format!("{indentation}    ")
            };
            edits.push(Edit::insert(
                owner.span().byte_range().end,
                format!(
                    "\n\n{derives}{indentation}struct {name} {{\n{field_indent}{fields_text},\n{indentation}}}"
                ),
            ));
            edits.push(Edit::replace(range, format!("{component}: {name}")));
            Rewrite::Extract {
                component,
                type_name: name,
                moved: selected
                    .iter()
                    .filter_map(|field| field.ident.as_ref())
                    .map(canonical_ident)
                    .collect(),
            }
        }
        Action::ExtractDelegate => {
            let component = identifier(detail)?;
            check_field_name(&component, fields)?;
            check_type_name(&syntax, &name)?;
            let selected_impl =
                selected_impl(&syntax, &source.selection).expect("selected inherent impl");
            let methods = extractable_methods(selected_impl, &source.selection)?;
            let mut helpers = String::new();
            for method in methods {
                let body = method.block.span().byte_range();
                let method_start = method.span().byte_range().start;
                let indentation = line_indent(&source.text, method_start);
                let arguments = delegate_arguments(method)?;
                helpers.push_str(indentation);
                helpers.push_str(&source.text[method_start..body.end]);
                helpers.push('\n');
                edits.push(Edit::replace(
                    body,
                    format!("{{ self.{component}.{}({arguments}) }}", method.sig.ident),
                ));
            }
            let start = selected_impl.impl_token.span.byte_range().start;
            let indent = line_indent(&source.text, start);
            edits.push(Edit::insert(
                selected_impl.span().byte_range().end,
                format!("\n\n{derives}{indent}struct {name};\n\n{indent}impl {name} {{\n{helpers}{indent}}}"),
            ));
            add_field(
                &source.text,
                fields,
                &format!("{component}: {name}"),
                &mut edits,
            );
            Rewrite::Add {
                field: component,
                literal: None,
                type_name: name,
            }
        }
    };

    let owner_name = canonical_ident(&owner.ident);
    let owner_scope = OwnerScope::new(&syntax, &owner_name, owner.span(), change.moved())?;
    let mut rewriter = Rewriter {
        owner: owner_scope,
        change: &change,
        edits,
        problem: None,
    };
    rewriter.visit_file(&syntax);
    if let Some(problem) = rewriter.problem {
        return Err(problem);
    }

    let text = apply_edits(&source.text, rewriter.edits)?;
    syn::parse_file(&text)
        .map_err(|_| "The proposed Rust change is invalid. No edit was staged.")?;
    Ok(Plan {
        text,
        creates: Vec::new(),
    })
}

fn canonical_ident(ident: &Ident) -> String {
    ident.unraw().to_string()
}

fn canonical_name(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

fn identifier(input: &str) -> Result<String, String> {
    syn::parse_str::<Ident>(input.trim())
        .map(|ident| ident.to_string())
        .map_err(|_| "Enter a valid Rust identifier.".into())
}

fn selected_record<'a>(syntax: &'a syn::File, selection: &Range<usize>) -> Option<&'a ItemStruct> {
    syntax.items.iter().find_map(|item| match item {
        Item::Struct(item) if contains(&item.span().byte_range(), selection) => Some(item),
        _ => None,
    })
}

fn selected_impl<'a>(syntax: &'a syn::File, selection: &Range<usize>) -> Option<&'a ItemImpl> {
    syntax.items.iter().find_map(|item| match item {
        Item::Impl(item)
            if item.trait_.is_none()
                && item.generics.params.is_empty()
                && item.generics.where_clause.is_none()
                && contains(&item.span().byte_range(), selection) =>
        {
            Some(item)
        }
        _ => None,
    })
}

fn select_method<'a>(
    implementation: &'a ItemImpl,
    selection: &Range<usize>,
) -> Option<&'a ImplItemFn> {
    implementation.items.iter().find_map(|item| match item {
        ImplItem::Fn(method) if contains(&method.block.span().byte_range(), selection) => {
            Some(method)
        }
        _ => None,
    })
}

fn selected_fields<'a>(
    fields: &'a syn::FieldsNamed,
    selection: &Range<usize>,
) -> Result<Vec<&'a Field>, String> {
    let selected: Vec<_> = fields
        .named
        .iter()
        .filter(|field| touches(&field.span().byte_range(), selection))
        .collect();
    if selected.is_empty() {
        return Err("Select one or more adjacent named fields in the struct definition.".into());
    }
    if selected
        .iter()
        .any(|field| !matches!(field.vis, Visibility::Inherited))
    {
        return Err("Extract only private fields, whose uses stay in this module.".into());
    }
    Ok(selected)
}

fn private_record<'a>(
    record: &'a ItemStruct,
    source: &str,
) -> Result<(&'a syn::FieldsNamed, String), String> {
    if !matches!(record.vis, Visibility::Inherited)
        || !record.generics.params.is_empty()
        || record.generics.where_clause.is_some()
    {
        return Err(
            "Use a private Rust struct with named fields and no generic parameters.".into(),
        );
    }
    let Fields::Named(fields) = &record.fields else {
        return Err("This refactoring requires a struct with named fields.".into());
    };
    if fields
        .named
        .iter()
        .any(|field| field.attrs.iter().any(|attr| !attr.path().is_ident("doc")))
    {
        return Err(
            "This refactoring cannot preserve conditional or specially attributed fields.".into(),
        );
    }
    let mut derives = String::new();
    for attr in &record.attrs {
        if attr.path().is_ident("doc") {
            continue;
        }
        if !attr.path().is_ident("derive") {
            return Err(
                "This refactoring cannot preserve custom attributes or a fixed struct layout."
                    .into(),
            );
        }
        let traits = attr
            .parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)
            .map_err(|_| "The struct's derive list is not supported.")?;
        if traits.iter().any(|path| {
            path.get_ident().is_none_or(|name| {
                !matches!(
                    name.to_string().as_str(),
                    "Clone" | "Copy" | "Default" | "PartialEq" | "Eq"
                )
            })
        }) {
            return Err("Supported derives are Clone, Copy, Default, PartialEq, and Eq.".into());
        }
        let indentation = line_indent(source, record.struct_token.span.byte_range().start);
        derives.push_str(indentation);
        derives.push_str(&source[attr.span().byte_range()]);
        derives.push('\n');
    }
    Ok((fields, derives))
}

fn check_field_name(name: &str, fields: &syn::FieldsNamed) -> Result<(), String> {
    if fields.named.iter().any(|field| {
        field
            .ident
            .as_ref()
            .is_some_and(|ident| ident.unraw() == canonical_name(name))
    }) {
        return Err(format!("A field named {name} already exists."));
    }
    Ok(())
}

fn check_type_name(syntax: &syn::File, name: &str) -> Result<(), String> {
    struct Names<'a> {
        name: &'a str,
        exists: bool,
    }

    impl<'ast> Visit<'ast> for Names<'_> {
        fn visit_ident(&mut self, ident: &'ast Ident) {
            self.exists |= ident.unraw() == canonical_name(self.name);
        }
    }

    let mut names = Names {
        name,
        exists: false,
    };
    names.visit_file(syntax);
    if names.exists {
        return Err(format!(
            "The identifier {name} is already in use in this file."
        ));
    }
    Ok(())
}

fn literal_expression(method: &ImplItemFn, selection: &Range<usize>) -> Option<ExprLit> {
    struct Literals<'a> {
        selection: &'a Range<usize>,
        selected: Option<ExprLit>,
    }

    impl<'ast> Visit<'ast> for Literals<'_> {
        fn visit_expr_lit(&mut self, literal: &'ast ExprLit) {
            if literal.attrs.is_empty() && touches(&literal.span().byte_range(), self.selection) {
                self.selected = Some(literal.clone());
            }
        }

        // These scopes cannot read fields of the current method's receiver.
        fn visit_expr_const(&mut self, _expression: &'ast syn::ExprConst) {}
        fn visit_expr_closure(&mut self, _expression: &'ast syn::ExprClosure) {}
        fn visit_expr_async(&mut self, _expression: &'ast syn::ExprAsync) {}
        fn visit_expr_reference(&mut self, _expression: &'ast syn::ExprReference) {}
        fn visit_pat(&mut self, _pattern: &'ast Pat) {}
        fn visit_type(&mut self, _ty: &'ast Type) {}
        fn visit_item(&mut self, _item: &'ast Item) {}

        fn visit_expr_repeat(&mut self, expression: &'ast syn::ExprRepeat) {
            self.visit_expr(&expression.expr);
        }
    }

    let mut literals = Literals {
        selection,
        selected: None,
    };
    literals.visit_block(&method.block);
    let literal = literals.selected?;
    let range = literal.span().byte_range();
    (selection.is_empty() || contains(selection, &range)).then_some(literal)
}

fn literal_type(method: &ImplItemFn, expression: &ExprLit, detail: &str) -> Result<String, String> {
    let literal = &expression.lit;
    let hint = match literal {
        Lit::Str(_) => "&'static str",
        Lit::Char(_) => "char",
        Lit::Bool(_) => "bool",
        Lit::Byte(_) => "u8",
        Lit::Int(value) if !value.suffix().is_empty() => value.suffix(),
        Lit::Int(_) => "",
        Lit::Float(value) if !value.suffix().is_empty() => value.suffix(),
        Lit::Float(_) => "",
        _ => return Err("Select a boolean, character, number, or string literal.".into()),
    };
    let inferred = if hint.is_empty() {
        contextual_literal_type(method, expression)
    } else {
        Some(hint.to_owned())
    };
    let ty = match (detail, inferred.as_deref()) {
        ("", Some(inferred)) => inferred,
        ("", None) => {
            return Err("Enter the Rust field type for this unsuffixed numeric literal.".into());
        }
        (detail, Some(inferred)) if detail != inferred => {
            return Err(format!(
                "The selected expression has type {inferred}. Enter the same field type."
            ));
        }
        (detail, _) => detail,
    };
    let matches = match literal {
        Lit::Int(value) if value.suffix().is_empty() => {
            let number = value.base10_parse::<u128>().ok();
            let maximum = match ty {
                "i8" => Some(i8::MAX as u128),
                "i16" => Some(i16::MAX as u128),
                "i32" => Some(i32::MAX as u128),
                "i64" | "isize" => Some(i64::MAX as u128),
                "i128" => Some(i128::MAX as u128),
                "u8" => Some(u8::MAX as u128),
                "u16" => Some(u16::MAX as u128),
                "u32" => Some(u32::MAX as u128),
                "u64" | "usize" => Some(u64::MAX as u128),
                "u128" => Some(u128::MAX),
                _ => None,
            };
            number
                .zip(maximum)
                .is_some_and(|(number, maximum)| number <= maximum)
        }
        Lit::Float(value) if value.suffix().is_empty() => match ty {
            "f32" => value.base10_parse::<f32>().is_ok_and(f32::is_finite),
            "f64" => value.base10_parse::<f64>().is_ok_and(f64::is_finite),
            _ => false,
        },
        _ => ty == hint,
    };
    if !matches {
        return Err("Use a scalar field type that can represent the selected literal.".into());
    }
    Ok(ty.to_owned())
}

fn contextual_literal_type(method: &ImplItemFn, literal: &ExprLit) -> Option<String> {
    let syn::ReturnType::Type(_, ty) = &method.sig.output else {
        return None;
    };
    let Some(syn::Stmt::Expr(tail, terminator)) = method.block.stmts.last() else {
        return None;
    };
    let tail = match tail {
        Expr::Return(returned) => returned.expr.as_deref()?,
        tail if terminator.is_none() => tail,
        _ => return None,
    };
    if tail.span().byte_range() != literal.span().byte_range() {
        return None;
    }
    let ty = plain_type_name(ty).map(canonical_ident)?;
    matches!(
        ty.as_str(),
        "i8" | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
    )
    .then_some(ty)
}

fn extractable_methods<'a>(
    implementation: &'a ItemImpl,
    selection: &Range<usize>,
) -> Result<Vec<&'a ImplItemFn>, String> {
    let mut selected = Vec::new();
    for item in &implementation.items {
        if touches(&item.span().byte_range(), selection) {
            if let ImplItem::Fn(method) = item {
                selected.push(method);
            } else {
                return Err(
                    "Select instance methods without associated constants or types.".into(),
                );
            }
        }
    }
    if selected.is_empty() {
        return Err("Select one or more instance methods in an inherent impl.".into());
    }
    let methods: BTreeSet<_> = selected
        .iter()
        .map(|method| canonical_ident(&method.sig.ident))
        .collect();
    for method in &selected {
        let _ = delegate_arguments(method)?;
        let mut uses = DelegateUses {
            methods: &methods,
            invalid: false,
        };
        uses.visit_impl_item_fn(method);
        if uses.invalid {
            return Err(format!(
                "{} reads owner state or calls a method outside the selection. Select only helpers that use their parameters or call other selected helpers.",
                method.sig.ident
            ));
        }
    }
    Ok(selected)
}

fn delegate_arguments(method: &ImplItemFn) -> Result<String, String> {
    let signature = &method.sig;
    if signature.constness.is_some()
        || signature.asyncness.is_some()
        || signature.unsafety.is_some()
        || signature.abi.is_some()
        || signature.variadic.is_some()
        || !signature.generics.params.is_empty()
        || signature.generics.where_clause.is_some()
        || method.attrs.iter().any(|attr| !attr.path().is_ident("doc"))
        || !matches!(signature.receiver(), Some(receiver) if receiver.reference.is_some() && receiver.colon_token.is_none())
    {
        return Err(format!(
            "{} must be a non-generic instance helper with a borrowed self receiver.",
            signature.ident
        ));
    }
    signature
        .inputs
        .iter()
        .skip(1)
        .map(|argument| {
            if let syn::FnArg::Typed(argument) = argument
                && let Pat::Ident(pattern) = &*argument.pat
                && pattern.subpat.is_none()
                && pattern.by_ref.is_none()
            {
                Ok(pattern.ident.to_string())
            } else {
                Err(format!(
                    "{} must use simple named parameters.",
                    signature.ident
                ))
            }
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|arguments| arguments.join(", "))
}

struct DelegateUses<'a> {
    methods: &'a BTreeSet<String>,
    invalid: bool,
}

impl<'ast> Visit<'ast> for DelegateUses<'_> {
    fn visit_receiver(&mut self, _receiver: &'ast syn::Receiver) {}

    fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
        self.invalid |= path.path.is_ident("self");
        visit::visit_expr_path(self, path);
    }

    fn visit_ident(&mut self, ident: &'ast Ident) {
        self.invalid |= ident == "Self";
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if matches!(&*call.receiver, Expr::Path(path) if path.path.is_ident("self"))
            && self.methods.contains(&canonical_ident(&call.method))
        {
            for argument in &call.args {
                self.visit_expr(argument);
            }
        } else {
            visit::visit_expr_method_call(self, call);
        }
    }

    fn visit_macro(&mut self, call: &'ast syn::Macro) {
        self.invalid |= tokens_contain(call.tokens.clone(), |name| matches!(name, "self" | "Self"));
    }
}

enum Rewrite {
    Add {
        field: String,
        literal: Option<String>,
        type_name: String,
    },
    Extract {
        component: String,
        type_name: String,
        moved: BTreeSet<String>,
    },
}

impl Rewrite {
    fn moved(&self) -> Option<&BTreeSet<String>> {
        match self {
            Self::Extract { moved, .. } => Some(moved),
            Self::Add { .. } => None,
        }
    }
}

struct Rewriter<'a> {
    owner: OwnerScope,
    change: &'a Rewrite,
    edits: Vec<Edit>,
    problem: Option<String>,
}

impl Rewriter<'_> {
    fn owner_path(&mut self, path: &Path) -> bool {
        if self.owner.matches(path) {
            return true;
        }
        if path
            .segments
            .last()
            .is_some_and(|last| last.ident.unraw() == self.owner.name)
        {
            self.problem = Some(format!(
                "A qualified reference to {} cannot be resolved safely in this file.",
                self.owner.name
            ));
        }
        false
    }

    fn group_members<'a>(
        &mut self,
        members: impl Iterator<Item = (&'a Member, Span)>,
        complete: bool,
        allow_none: bool,
    ) {
        let Rewrite::Extract {
            component,
            type_name,
            moved,
        } = self.change
        else {
            return;
        };
        let matching: Vec<_> = members
            .enumerate()
            .filter_map(|(index, (member, span))| match member {
                Member::Named(name) if moved.contains(&canonical_ident(name)) => {
                    Some((index, span.byte_range()))
                }
                _ => None,
            })
            .collect();
        if matching.is_empty() && allow_none {
            return;
        }
        if matching.is_empty()
            || complete && matching.len() != moved.len()
            || matching.windows(2).any(|pair| pair[0].0 + 1 != pair[1].0)
        {
            self.problem = Some("The fields must appear together in every affected Rust initializer or pattern. Split record updates are unsupported.".into());
            return;
        }
        let first = &matching.first().expect("matched field").1;
        let last = &matching.last().expect("matched field").1;
        self.edits.push(Edit::insert(
            first.start,
            format!("{component}: {} {{ ", self.owner.module_type(type_name)),
        ));
        let rest = if complete || matching.len() == moved.len() {
            ""
        } else {
            ", .."
        };
        self.edits
            .push(Edit::insert(last.end, format!("{rest} }}")));
    }
}

impl<'ast> Visit<'ast> for Rewriter<'_> {
    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        self.owner.depth += 1;
        let previous = std::mem::replace(&mut self.owner.instance, false);
        visit::visit_item_mod(self, module);
        self.owner.instance = previous;
        self.owner.depth -= 1;
    }

    fn visit_item_impl(&mut self, item: &'ast ItemImpl) {
        let selected = match &*item.self_ty {
            Type::Path(path) => self.owner_path(&path.path),
            _ => false,
        };
        let previous = std::mem::replace(&mut self.owner.instance, selected);
        visit::visit_item_impl(self, item);
        self.owner.instance = previous;
    }

    fn visit_expr_struct(&mut self, expression: &'ast syn::ExprStruct) {
        if self.owner_path(&expression.path) {
            match self.change {
                Rewrite::Add {
                    field,
                    literal,
                    type_name,
                } => {
                    let value = literal
                        .clone()
                        .unwrap_or_else(|| self.owner.module_type(type_name));
                    self.edits.push(Edit::insert(
                        expression.brace_token.span.open().byte_range().end,
                        format!(" {field}: {value}, "),
                    ));
                }
                Rewrite::Extract { .. } => {
                    self.group_members(
                        expression
                            .fields
                            .iter()
                            .map(|field| (&field.member, field.span())),
                        true,
                        expression.rest.is_some(),
                    );
                }
            }
        }
        visit::visit_expr_struct(self, expression);
    }

    fn visit_pat_struct(&mut self, pattern: &'ast syn::PatStruct) {
        if self.owner_path(&pattern.path) {
            match self.change {
                Rewrite::Add { .. } if pattern.rest.is_none() => {
                    let prefix = if pattern.fields.is_empty() || pattern.fields.trailing_punct() {
                        ""
                    } else {
                        ","
                    };
                    self.edits.push(Edit::insert(
                        pattern.brace_token.span.close().byte_range().start,
                        format!("{prefix} .. "),
                    ));
                }
                Rewrite::Extract { .. } => self.group_members(
                    pattern
                        .fields
                        .iter()
                        .map(|field| (&field.member, field.span())),
                    pattern.rest.is_none(),
                    pattern.rest.is_some(),
                ),
                Rewrite::Add { .. } => {}
            }
        }
        visit::visit_pat_struct(self, pattern);
    }

    fn visit_expr_field(&mut self, expression: &'ast syn::ExprField) {
        if let Rewrite::Extract {
            component, moved, ..
        } = self.change
            && let Member::Named(member) = &expression.member
            && moved.contains(&canonical_ident(member))
        {
            if self.owner.is_value(&expression.base) {
                self.edits.push(Edit::insert(
                    member.span().byte_range().start,
                    format!("{component}."),
                ));
            } else {
                self.problem = Some(format!(
                    "The owner of .{member} cannot be confirmed. Give that value an explicit struct type or refactor it separately."
                ));
            }
        }
        visit::visit_expr_field(self, expression);
    }
}

fn plain_type_name(ty: &Type) -> Option<&Ident> {
    match ty {
        Type::Path(path) if path.qself.is_none() => path.path.get_ident(),
        _ => None,
    }
}

struct OwnerScope {
    name: String,
    depth: usize,
    instance: bool,
    bindings: BTreeSet<String>,
}

impl OwnerScope {
    fn module_type(&self, name: &str) -> String {
        format!("{}{name}", "super::".repeat(self.depth))
    }

    fn new(
        syntax: &syn::File,
        name: &str,
        definition: Span,
        moved: Option<&BTreeSet<String>>,
    ) -> Result<Self, String> {
        let mut probe = Bindings::new(name, definition.byte_range(), moved);
        probe.visit_file(syntax);
        if let Some(problem) = probe.problem {
            return Err(problem);
        }
        Ok(Self {
            name: name.into(),
            depth: 0,
            instance: false,
            bindings: probe
                .counts
                .into_iter()
                .filter_map(|(name, (count, owners))| (count == owners).then_some(name))
                .collect(),
        })
    }

    fn matches(&self, path: &Path) -> bool {
        if let Some(ident) = path.get_ident() {
            return ident.unraw() == self.name || self.instance && ident == "Self";
        }
        let mut segments = path.segments.iter();
        path.leading_colon.is_none()
            && segments.len() == 2
            && segments.next().is_some_and(|segment| {
                self.depth == 0 && segment.ident == "self"
                    || self.depth == 1 && segment.ident == "super"
            })
            && segments
                .next()
                .is_some_and(|segment| segment.ident.unraw() == self.name)
    }

    fn is_type(&self, ty: &Type) -> bool {
        match ty {
            Type::Path(path) if path.qself.is_none() => self.matches(&path.path),
            Type::Reference(ty) => self.is_type(&ty.elem),
            Type::Paren(ty) => self.is_type(&ty.elem),
            _ => false,
        }
    }

    fn is_value(&self, expression: &Expr) -> bool {
        match expression {
            Expr::Path(path) if path.qself.is_none() => {
                self.instance && path.path.is_ident("self")
                    || path
                        .path
                        .get_ident()
                        .is_some_and(|name| self.bindings.contains(&canonical_ident(name)))
            }
            Expr::Struct(value) if value.qself.is_none() => self.matches(&value.path),
            Expr::Reference(value) => self.is_value(&value.expr),
            Expr::Paren(value) => self.is_value(&value.expr),
            Expr::Group(value) => self.is_value(&value.expr),
            Expr::Unary(value) if matches!(value.op, syn::UnOp::Deref(_)) => {
                self.is_value(&value.expr)
            }
            _ => false,
        }
    }
}

struct Bindings<'a> {
    owner: OwnerScope,
    definition: Range<usize>,
    moved: Option<&'a BTreeSet<String>>,
    counts: BTreeMap<String, (usize, usize)>,
    problem: Option<String>,
}

impl<'a> Bindings<'a> {
    fn new(name: &str, definition: Range<usize>, moved: Option<&'a BTreeSet<String>>) -> Self {
        Self {
            owner: OwnerScope {
                name: name.into(),
                depth: 0,
                instance: false,
                bindings: BTreeSet::new(),
            },
            definition,
            moved,
            counts: BTreeMap::new(),
            problem: None,
        }
    }

    fn record_owner(&mut self, pattern: &Pat) {
        let pattern = match pattern {
            Pat::Type(typed) => &*typed.pat,
            pattern => pattern,
        };
        if let Pat::Ident(pattern) = pattern
            && pattern.subpat.is_none()
        {
            self.counts
                .entry(canonical_ident(&pattern.ident))
                .or_default()
                .1 += 1;
        }
    }

    fn check_import(&mut self, tree: &syn::UseTree) {
        use syn::UseTree;
        match tree {
            UseTree::Path(path) if path.ident == "super" && matches!(&*path.tree, UseTree::Glob(_)) => {}
            UseTree::Path(path) => self.check_import(&path.tree),
            UseTree::Group(group) => {
                for tree in &group.items {
                    self.check_import(tree);
                }
            }
            UseTree::Name(name) if name.ident.unraw() == self.owner.name => self.problem = Some("A named import can make struct ownership ambiguous. Use direct same-module references for this refactoring.".into()),
            UseTree::Rename(name) if name.ident.unraw() == self.owner.name || name.rename.unraw() == self.owner.name => self.problem = Some("Resolve aliases of this struct before refactoring.".into()),
            UseTree::Glob(_) => self.problem = Some("Use explicit imports so the refactoring can confirm struct ownership.".into()),
            _ => (),
        }
    }

    fn check_type_definition(&mut self, ident: &Ident, definition: Span) {
        if ident.unraw() == self.owner.name && definition.byte_range() != self.definition {
            self.problem =
                Some("A second type with this name makes the affected struct ambiguous.".into());
        }
    }

    fn record_value(&mut self, ident: &Ident, ty: &Type) {
        let counts = self.counts.entry(canonical_ident(ident)).or_default();
        counts.0 += 1;
        counts.1 += usize::from(self.owner.is_type(ty));
    }
}

impl<'ast> Visit<'ast> for Bindings<'_> {
    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        if module.content.is_none() {
            self.problem = Some(
                "This module has out-of-file child modules that may use its private structs. Refactor within a self-contained Rust module.".into()
            );
            return;
        }
        self.owner.depth += 1;
        let previous = std::mem::replace(&mut self.owner.instance, false);
        visit::visit_item_mod(self, module);
        self.owner.instance = previous;
        self.owner.depth -= 1;
    }

    fn visit_item_struct(&mut self, item: &'ast ItemStruct) {
        self.check_type_definition(&item.ident, item.span());
        visit::visit_item_struct(self, item);
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        self.check_type_definition(&item.ident, item.span());
        visit::visit_item_enum(self, item);
    }

    fn visit_item_union(&mut self, item: &'ast syn::ItemUnion) {
        self.check_type_definition(&item.ident, item.span());
        visit::visit_item_union(self, item);
    }

    fn visit_type_param(&mut self, param: &'ast syn::TypeParam) {
        self.check_type_definition(&param.ident, param.span());
        visit::visit_type_param(self, param);
    }

    fn visit_item_static(&mut self, item: &'ast syn::ItemStatic) {
        self.record_value(&item.ident, &item.ty);
        visit::visit_item_static(self, item);
    }

    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        self.record_value(&item.ident, &item.ty);
        visit::visit_item_const(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast ItemImpl) {
        let selected = self.owner.is_type(&item.self_ty);
        let previous = std::mem::replace(&mut self.owner.instance, selected);
        visit::visit_item_impl(self, item);
        self.owner.instance = previous;
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.check_import(&item.tree);
    }

    fn visit_item_type(&mut self, item: &'ast syn::ItemType) {
        struct Mentions<'a> {
            owner: &'a str,
            found: bool,
        }

        impl<'ast> Visit<'ast> for Mentions<'_> {
            fn visit_ident(&mut self, ident: &'ast Ident) {
                self.found |= ident.unraw() == self.owner || ident == "Self";
            }
        }

        let mut mentions = Mentions {
            owner: &self.owner.name,
            found: false,
        };
        mentions.visit_type(&item.ty);
        if mentions.found || item.ident.unraw() == self.owner.name {
            self.problem = Some("Resolve type aliases of this struct before refactoring.".into());
        }
    }

    fn visit_macro(&mut self, call: &'ast syn::Macro) {
        let known = call.path.get_ident().is_some_and(|name| {
            matches!(
                name.to_string().as_str(),
                "assert"
                    | "assert_eq"
                    | "assert_ne"
                    | "debug_assert"
                    | "debug_assert_eq"
                    | "debug_assert_ne"
                    | "dbg"
                    | "eprint"
                    | "eprintln"
                    | "format"
                    | "format_args"
                    | "matches"
                    | "panic"
                    | "print"
                    | "println"
                    | "todo"
                    | "unimplemented"
                    | "unreachable"
                    | "vec"
                    | "write"
                    | "writeln"
                    | "env"
                    | "option_env"
                    | "include_str"
                    | "include_bytes"
            )
        });
        if !known
            || tokens_contain(call.tokens.clone(), |name| {
                name == self.owner.name
                    || name == "Self"
                    || self.moved.is_some_and(|fields| fields.contains(name))
            })
        {
            self.problem = Some("The file contains a macro whose expansion or arguments may use the affected struct or fields.".into());
        }
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        if !matches!(&local.pat, Pat::Type(_))
            && local
                .init
                .as_ref()
                .is_some_and(|initial| self.owner.is_value(&initial.expr))
        {
            self.record_owner(&local.pat);
        }
        visit::visit_local(self, local);
    }

    fn visit_pat_type(&mut self, pattern: &'ast syn::PatType) {
        if self.owner.is_type(&pattern.ty) {
            self.record_owner(&pattern.pat);
        }
        visit::visit_pat_type(self, pattern);
    }

    fn visit_pat_ident(&mut self, pattern: &'ast syn::PatIdent) {
        self.counts
            .entry(canonical_ident(&pattern.ident))
            .or_default()
            .0 += 1;
        visit::visit_pat_ident(self, pattern);
    }
}

fn tokens_contain(tokens: TokenStream, matches: impl Fn(&str) -> bool + Copy) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Ident(ident) => matches(&canonical_ident(&ident)),
        TokenTree::Group(group) => tokens_contain(group.stream(), matches),
        _ => false,
    })
}

fn add_field(text: &str, fields: &syn::FieldsNamed, definition: &str, edits: &mut Vec<Edit>) {
    let open = fields.brace_token.span.open().byte_range();
    let indentation = line_indent(text, open.start);
    let field_indent = fields.named.first().map_or_else(
        || format!("{indentation}    "),
        |first| {
            let indent = line_indent(text, first.span().byte_range().start);
            if indent.len() > indentation.len() {
                indent.to_owned()
            } else {
                format!("{indentation}    ")
            }
        },
    );
    let tail = &text[open.end..];
    let padding = if tail.starts_with(['\r', '\n']) {
        ""
    } else {
        "\n"
    };
    edits.push(Edit::insert(
        open.end,
        format!("\n{field_indent}{definition},{padding}"),
    ));
}

fn line_indent(text: &str, index: usize) -> &str {
    let before = text[..index].rsplit('\n').next().unwrap_or_default();
    let size = before
        .bytes()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .count();
    &before[..size]
}

fn contains(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

fn touches(item: &Range<usize>, selection: &Range<usize>) -> bool {
    if selection.is_empty() {
        item.contains(&selection.start)
    } else {
        item.start < selection.end && selection.start < item.end
    }
}

struct Edit {
    range: Range<usize>,
    replacement: String,
}

impl Edit {
    fn insert(at: usize, replacement: String) -> Self {
        Self::replace(at..at, replacement)
    }

    fn replace(range: Range<usize>, replacement: String) -> Self {
        Self { range, replacement }
    }
}

fn apply_edits(source: &str, mut edits: Vec<Edit>) -> Result<String, String> {
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    let mut output = String::with_capacity(source.len());
    let mut cursor = 0;
    for edit in edits {
        let before = source
            .get(cursor..edit.range.start)
            .ok_or("The Rust refactoring produced overlapping edits.")?;
        if source.get(edit.range.clone()).is_none() {
            return Err("The Rust refactoring found an invalid source boundary.".into());
        }
        output.push_str(before);
        output.push_str(&edit.replacement);
        cursor = edit.range.end;
    }
    output.push_str(&source[cursor..]);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf, process::Command};

    fn request(text: &str, selected: &str) -> Source {
        let start = text.find(selected).expect("selection occurs in fixture");
        Source {
            root: PathBuf::from("/project"),
            path: PathBuf::from("/project/demo.rs"),
            text: text.into(),
            selection: start..start + selected.len(),
        }
    }

    fn refactor(
        action: Action,
        text: &str,
        selected: &str,
        name: &str,
        details: &str,
    ) -> Result<String, String> {
        plan(
            action,
            &request(text, selected),
            &Inputs {
                name: name.into(),
                details: details.into(),
            },
        )
        .map(|plan| plan.text)
    }

    fn assert_runs(text: &str) {
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("fixture.rs");
        let binary = fixture.path().join("fixture");
        fs::write(&source, text).unwrap();
        let compiled = Command::new("rustc")
            .args(["--edition=2024", "-o"])
            .arg(&binary)
            .arg(&source)
            .output()
            .expect("run Rust compiler");
        assert!(
            compiled.status.success(),
            "compilation failed\n{}\n{text}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let ran = Command::new(binary).output().unwrap();
        assert!(
            ran.status.success(),
            "fixture failed\n{}",
            String::from_utf8_lossy(&ran.stderr)
        );
    }

    #[test]
    fn introduces_field_and_updates_literals_updates_and_patterns() {
        let text = r#"
// Métre
struct Meter { size: u32 }
impl Meter {
    fn new() -> Self { Self { size: 2 } }
    fn cap(&self) -> u32 { 100 }
}

fn main() {
    let source = Meter::new();
    let updated = r#Meter { size: source.cap(), ..source };
    let Meter { size } = updated;
    assert_eq!(size, 100);
}
"#;
        let output = refactor(Action::IntroduceField, text, "100", "limit", "").unwrap();
        assert!(output.contains("limit: u32"));
        assert!(output.contains("self.limit"));
        assert!(output.contains("limit: 100"));
        assert_runs(&output);
    }

    #[test]
    fn rejects_introducing_fields_in_derived_default_and_capturing_closures() {
        let default =
            "#[derive(Default)] struct Owner { n: i32 } impl Owner { fn n(&self) -> i32 { 21 } }";
        assert!(
            refactor(Action::IntroduceField, default, "21", "value", "")
                .unwrap_err()
                .contains("Default")
        );

        let closure = "struct Owner {} impl Owner { fn n(&self) -> impl Fn() -> u8 { || 21u8 } }";
        assert!(refactor(Action::IntroduceField, closure, "21u8", "value", "").is_err());
    }

    #[test]
    fn extracts_adjacent_fields_updates_accesses_and_preserves_evaluation_order() {
        let text = r#"
use std::cell::RefCell;

#[derive(Clone, Default, PartialEq, Eq)]
struct Meter {
    // Measured positions
    start: u32,
    end: u32,
    scale: u32,
}

impl Meter {
    fn distance(&self) -> u32 { (self.end - self.start) * self.scale }
}

mod child {
    pub(super) fn initial() -> u32 {
        let meter = super::Meter { start: 5, end: 9, scale: 1 };
        super::via_pattern(meter)
    }
}

fn via_binding(value: &Meter) -> u32 { value.end }
fn via_pattern(Meter { start, .. }: Meter) -> u32 { start }

fn main() {
    let order = RefCell::new(Vec::new());
    let record = |x| { order.borrow_mut().push(x); x };
    let meter = Meter { start: record(1), end: record(4), scale: record(10) };
    let distance = meter.distance();
    let endpoint = via_binding(&meter);
    let initial = via_pattern(meter);
    assert_eq!(distance, 30);
    assert_eq!(endpoint, 4);
    assert_eq!(initial, 1);
    assert_eq!(child::initial(), 5);
    assert_eq!(*order.borrow(), [1, 4, 10]);
}
"#;
        let output = refactor(
            Action::ExtractFields,
            text,
            "start: u32,
    end: u32",
            "Interval",
            "interval",
        )
        .unwrap();
        assert!(output.contains("struct Interval"));
        assert!(output.contains("self.interval.end"));
        assert!(output.contains("value.interval.end"));
        assert_runs(&output);
    }

    #[test]
    fn rejects_extracts_with_interleaved_initializers_or_external_modules() {
        let partition = "struct Owner { start: u32, end: u32, scale: u32 } fn build() -> Owner { Owner { start: 1, scale: 2, end: 3 } }";
        assert!(
            refactor(
                Action::ExtractFields,
                partition,
                "start: u32, end: u32",
                "Span",
                "span"
            )
            .unwrap_err()
            .contains("together")
        );

        let external = "mod child; struct Owner { start: u32, end: u32 }";
        assert!(
            refactor(
                Action::ExtractFields,
                external,
                "start: u32",
                "Span",
                "span"
            )
            .unwrap_err()
            .contains("out-of-file child modules")
        );
    }

    #[test]
    fn extracts_selected_helpers_and_preserves_original_methods() {
        let text = r#"
#[derive(Default)]
struct Scale { base: u32 }
impl Scale {
    pub fn first(&self, n: u32) -> u32 { self.second(n) + 1 }
    fn second(&self, n: u32) -> u32 { n * 2 }
}
mod child {
    pub(super) fn call() -> u32 { super::Scale { base: 2 }.second(11) }
}
fn main() {
    let first = Scale::default().first(3);
    let second = child::call();
    assert_eq!(first, 7);
    assert_eq!(second, 22);
}
"#;
        let methods = "pub fn first(&self, n: u32) -> u32 { self.second(n) + 1 }
    fn second(&self, n: u32) -> u32 { n * 2 }";
        let output = refactor(Action::ExtractDelegate, text, methods, "Scaler", "helper").unwrap();
        assert!(output.contains("self.helper.first(n)"));
        assert!(output.contains("self.helper.second(n)"));
        assert!(output.contains("impl Scaler"));
        assert_runs(&output);
    }

    #[test]
    fn rejects_delegation_when_the_method_depends_on_owner_state() {
        let text = "struct Owner { n: u32 } impl Owner { fn read(&self) -> u32 { self.n } }";
        assert!(
            refactor(
                Action::ExtractDelegate,
                text,
                "fn read",
                "Reader",
                "delegate"
            )
            .unwrap_err()
            .contains("reads owner state")
        );
    }
}
