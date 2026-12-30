"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { createRequire } = require("node:module");

function loadTypeScript(file, root) {
  const local = createRequire(file);
  const project = createRequire(path.join(root, "__sill_react__.cjs"));
  for (const resolve of [local, project]) {
    const library = tryResolve(resolve);
    if (library) return resolve(library);
  }
  throw new Error("Install the TypeScript package in this project and retry the React refactoring.");
}

function tryResolve(resolve) {
  try {
    return resolve.resolve("typescript");
  } catch (error) {
    if (error.code !== "MODULE_NOT_FOUND") throw error;
  }
}

function refactor(request, ts) {
  const { action, file, source, start, end, name } = request;
  const extension = path.extname(file);
  const javascript = [".js", ".jsx", ".mjs", ".cjs"].includes(extension);
  const kind = javascript ? ts.ScriptKind.JSX
    : extension === ".tsx" ? ts.ScriptKind.TSX : ts.ScriptKind.TS;
  const newline = source.includes("\r\n") ? "\r\n" : "\n";
  const parse = text => ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, kind);
  const ast = parse(source);
  const fail = message => { throw new Error(message); };
  if (ast.parseDiagnostics.length) {
    fail("Fix syntax errors in the active file before running this refactoring.");
  }
  const options = {
    allowJs: javascript,
    jsx: ts.JsxEmit.Preserve,
    target: ts.ScriptTarget.Latest,
    strictNullChecks: action === "extract" && !javascript,
    types: [],
    lib: action === "extract" && !javascript ? ["lib.es2022.d.ts"] : [],
  };
  const libDir = path.dirname(ts.getDefaultLibFilePath(options));
  const isLibrary = candidate => path.dirname(candidate) === libDir
    && /^lib\.[a-z0-9.]+\.d\.ts$/.test(path.basename(candidate));
  // The isolated checker cannot load React's JSX declarations from project dependencies.
  const jsxTypes = options.lib.length ? ts.createSourceFile(
    file + ".sill-jsx.d.ts", "declare namespace JSX { interface IntrinsicAttributes { key?: unknown } }",
    ts.ScriptTarget.Latest, true, ts.ScriptKind.TS,
  ) : undefined;
  function programFor(tree) {
    const host = ts.createCompilerHost(options);
    const { getSourceFile, readFile, fileExists } = host;
    host.getSourceFile = (candidate, ...args) => candidate === file ? tree
      : jsxTypes?.fileName === candidate ? jsxTypes
      : isLibrary(candidate) ? getSourceFile(candidate, ...args) : undefined;
    host.fileExists = candidate => candidate === file || candidate === jsxTypes?.fileName
      || (isLibrary(candidate) && fileExists(candidate));
    host.readFile = candidate => candidate === file ? tree.text
      : jsxTypes?.fileName === candidate ? jsxTypes.text
        : isLibrary(candidate) ? readFile(candidate) : undefined;
    host.resolveModuleNames = names => names.map(() => undefined);
    host.resolveTypeReferenceDirectives = names => names.map(() => undefined);
    return ts.createProgram(jsxTypes ? [file, jsxTypes.fileName] : [file], options, host);
  }
  const program = programFor(ast);
  const checker = program.getTypeChecker();
  const begin = node => node.getStart(ast);
  const preserve = node => node.getText(ast);
  const contains = (container, node) => container.pos <= node.pos && node.end <= container.end;
  const isComponentName = value => /^[A-Z][A-Za-z0-9_]*$/.test(value);
  const isJSX = node => ts.isJsxElement(node) || ts.isJsxSelfClosingElement(node) || ts.isJsxFragment(node);
  const symbol = node => checker.getSymbolAtLocation(node);
  const referenceSymbol = node => ts.isShorthandPropertyAssignment(node.parent) && node.parent.name === node
    ? checker.getShorthandAssignmentValueSymbol(node.parent) : symbol(node);
  const isReact = statement => ts.isImportDeclaration(statement)
    && ts.isStringLiteral(statement.moduleSpecifier)
    && statement.moduleSpecifier.text === "react";
  const hasModifier = (node, modifier) => node.modifiers?.some(item => item.kind === modifier);
  const identifiers = new Set();
  visit(ast, node => {
    if (ts.isIdentifier(node) && inReferencePosition(node)) identifiers.add(node.text);
  });

  function visit(node, callback) {
    if (callback(node) !== false) ts.forEachChild(node, child => { visit(child, callback); });
  }

  function fresh(preferred) {
    if (!identifiers.has(preferred)) return preferred;
    for (let index = 2; ; index++) {
      if (!identifiers.has(preferred + index)) return preferred + index;
    }
  }

  function span(node, value) {
    return [begin(node), node.end, value];
  }

  function rewrite(from, to, edits) {
    let changed = "";
    let cursor = from;
    for (const [low, high, value] of edits.sort((a, b) => a[0] - b[0])) {
      if (low < cursor || high < low || high > to) fail("These edits overlap in the active file.");
      changed += source.slice(cursor, low) + value;
      cursor = high;
    }
    return changed + source.slice(cursor, to);
  }

  function targetStatement() {
    return ast.statements.find(node => begin(node) <= start && end <= node.end);
  }

  function exported(node) {
    const exportModifier = hasModifier(node, ts.SyntaxKind.ExportKeyword);
    const defaultModifier = hasModifier(node, ts.SyntaxKind.DefaultKeyword);
    return `${exportModifier ? "export " : ""}${defaultModifier ? "default " : ""}`;
  }

  function checkComponentUses(nameNode, statement, convertingToClass) {
    if (!nameNode) return;
    const binding = symbol(nameNode);
    const callableMessage = convertingToClass
      ? "A local use relies on the component being a hoisted function or receiving a ref."
      : "A local use relies on the class value or on a ref to an instance of this component.";
    visit(ast, node => {
      if (!ts.isIdentifier(node) || node === nameNode || referenceSymbol(node) !== binding) return;
      const parent = node.parent;
      if (ts.isExportSpecifier(parent) || ts.isExportAssignment(parent)) return;
      if (ts.isJsxClosingElement(parent) && parent.tagName === node) return;
      if ((ts.isJsxOpeningElement(parent) || ts.isJsxSelfClosingElement(parent))
          && parent.tagName === node) {
        if (convertingToClass && begin(node) < begin(statement)) fail(callableMessage);
        for (const attribute of parent.attributes.properties) {
          if (ts.isJsxSpreadAttribute(attribute) || attribute.name.getText(ast) === "ref") {
            fail(callableMessage);
          }
        }
        return;
      }
      fail(callableMessage);
    });
  }

  function componentBinding(expression) {
    for (const statement of ast.statements.filter(isReact)) {
      const clause = statement.importClause;
      if (!clause || clause.isTypeOnly) continue;
      const imports = clause.namedBindings;
      if (imports && ts.isNamedImports(imports) && ts.isIdentifier(expression)) {
        const member = imports.elements.find(item => !item.isTypeOnly
          && (item.propertyName ?? item.name).text === "Component"
          && symbol(item.name) === symbol(expression));
        if (member) return member;
      }
      if (ts.isPropertyAccessExpression(expression) && expression.name.text === "Component") {
        const aliases = [clause.name, imports && ts.isNamespaceImport(imports) && imports.name];
        if (aliases.some(alias => alias && symbol(alias) === symbol(expression.expression))) {
          return statement;
        }
      }
    }
  }

  function importsWithoutUnusedBinding(binding, removed) {
    if (!ts.isImportSpecifier(binding)) return [];
    let used = false;
    visit(ast, node => {
      if (ts.isIdentifier(node) && node !== binding.name && !contains(removed, node)
          && referenceSymbol(node) === symbol(binding.name)) used = true;
    });
    if (used) return [];
    const namedImports = binding.parent;
    const clause = namedImports.parent;
    const declaration = clause.parent;
    if (namedImports.elements.length > 1) {
      const list = namedImports.elements;
      const index = list.indexOf(binding);
      // Keep comments attached to surrounding imports by leaving them untouched when present.
      const next = index + 1 < list.length;
      const low = next ? begin(binding) : list[index - 1].end;
      const high = next ? begin(list[index + 1]) : binding.end;
      if (/\/[/\*]/.test(source.slice(low, high))) {
        fail("Move comments out of the Component import specifier before converting it.");
      }
      return [[low, high, ""]];
    }
    if (clause.name) {
      const low = clause.name.end;
      if (/\/[/\*]/.test(source.slice(low, namedImports.end))) {
        fail("Move comments out of the Component import specifier before converting it.");
      }
      return [[low, namedImports.end, ""]];
    }
    const low = clause.pos;
    const high = declaration.moduleSpecifier.pos;
    if (/\/[/\*]/.test(source.slice(low, high))) {
      fail("Move comments out of the Component import specifier before converting it.");
    }
    if (clause.isTypeOnly) {
      const lineEnd = source.indexOf("\n", declaration.end);
      const after = lineEnd === -1 ? source.length : lineEnd;
      const trailing = source.slice(declaration.end, after);
      if (/^\s*$/.test(trailing) && !/\/[/\*]/.test(preserve(declaration))) {
        return [[begin(declaration), lineEnd === -1 ? after : after + 1, ""]];
      }
      return [[low, high, " type {} from"]];
    }
    return [[low, high, ""]];
  }

  function rejectScaffoldingComments(statement, body, signatureNodes = []) {
    const comments = ts.createScanner(ts.ScriptTarget.Latest, false, ts.LanguageVariant.Standard);
    let cursor = begin(statement);
    const spans = [...signatureNodes, body].map(node => [begin(node), node.end]).sort((a, b) => a[0] - b[0]);
    for (const [low, high] of [...spans, [statement.end, statement.end]]) {
      if (low > cursor) {
        comments.setText(source.slice(cursor, low));
        for (let token = comments.scan(); token !== ts.SyntaxKind.EndOfFileToken; token = comments.scan()) {
          if (token === ts.SyntaxKind.SingleLineCommentTrivia || token === ts.SyntaxKind.MultiLineCommentTrivia) {
            fail("Move comments on the declaration into its body before converting it.");
          }
        }
      }
      cursor = Math.max(cursor, high);
    }
  }

  function toFunction(statement) {
    if (!statement || !ts.isClassDeclaration(statement)
        || (statement.name ? !isComponentName(statement.name.text)
          : !hasModifier(statement, ts.SyntaxKind.DefaultKeyword))) {
      fail("Place the caret inside a top-level React class component.");
    }
    const base = statement.heritageClauses?.[0]?.types[0];
    const binding = base && componentBinding(base.expression);
    if (!binding || statement.typeParameters?.length || statement.heritageClauses.length !== 1
        || statement.heritageClauses[0].token !== ts.SyntaxKind.ExtendsKeyword
        || statement.heritageClauses[0].types.length !== 1 || (base.typeArguments?.length ?? 0) > 1
        || statement.modifiers?.some(item => ![ts.SyntaxKind.ExportKeyword, ts.SyntaxKind.DefaultKeyword].includes(item.kind))) {
      fail("Convert a plain class extending React.Component with at most one props type.");
    }
    const render = statement.members[0];
    if (statement.members.length !== 1 || !ts.isMethodDeclaration(render)
        || !ts.isIdentifier(render.name) || render.name.text !== "render"
        || render.parameters.length || render.typeParameters?.length || render.asteriskToken
        || render.questionToken || render.modifiers?.length || !render.body) {
      fail("Conversion requires a class with a single render method and no state, lifecycle methods, or other members.");
    }
    const props = fresh("props");
    const replacements = [];
    visit(render.body, node => {
      if (node.kind === ts.SyntaxKind.ThisKeyword) {
        let owner = node.parent;
        while (owner !== render && (!ts.isFunctionLike(owner) || ts.isArrowFunction(owner))) {
          owner = owner.parent;
        }
        if (owner !== render || !ts.isPropertyAccessExpression(node.parent)
            || node.parent.expression !== node || node.parent.name.text !== "props"
            || node.parent.questionDotToken
            || /\/[/\*]/.test(preserve(node.parent))) {
          fail("The render method uses class context beyond direct this.props access.");
        }
        if (isBindingWrite(node.parent, true)) fail("The render method mutates class props.");
        if (propertyAccessName(node.parent) === "ref") {
          fail("The render method reads the reserved ref prop.");
        }
        replacements.push(span(node.parent, props));
      }
      if (node.kind === ts.SyntaxKind.SuperKeyword || ts.isMetaProperty(node)
          || (ts.isIdentifier(node) && node.text === "arguments")) {
        fail("The render method depends on its class invocation context.");
      }
    });
    checkComponentUses(statement.name, statement, false);
    const propsType = base.typeArguments?.[0];
    rejectScaffoldingComments(statement, render.body, [propsType, render.type].filter(Boolean));
    const args = propsType ? `${replacements.length ? props : fresh("_props")}: Readonly<${preserve(propsType)}>`
      : replacements.length ? props : "";
    if (!javascript && replacements.length && !propsType) {
      fail("Add a React.Component props type before converting a render method that reads this.props.");
    }
    const returnType = render.type ? ": " + preserve(render.type) : "";
    const body = rewrite(begin(render.body), render.body.end, replacements);
    const componentName = statement.name ? " " + statement.name.text : " ";
    const declaration = `${exported(statement)}function${componentName}(${args})${returnType} ${body}`;
    return rewrite(0, source.length, [
      span(statement, declaration),
      ...importsWithoutUnusedBinding(binding, base.expression),
    ]);
  }

  function inReferencePosition(node) {
    const parent = node.parent;
    if (ts.isJsxAttribute(parent) && parent.name === node) return false;
    if (ts.isJsxClosingElement(parent)) return false;
    if ((ts.isJsxOpeningElement(parent) || ts.isJsxSelfClosingElement(parent))
        && parent.tagName === node && /^[a-z]/.test(node.text)) return false;
    if (ts.isPropertyAccessExpression(parent) && parent.name === node) return false;
    if (ts.isQualifiedName(parent) && parent.right === node) return false;
    return !((ts.isPropertyAssignment(parent) || ts.isMethodDeclaration(parent)
      || ts.isPropertyDeclaration(parent)) && parent.name === node)
      && !(ts.isBindingElement(parent) && parent.propertyName === node);
  }

  function isWriteTarget(node) {
    const parent = node.parent;
    if (ts.isBinaryExpression(parent) && parent.left === node) {
      return parent.operatorToken.kind >= ts.SyntaxKind.FirstAssignment
        && parent.operatorToken.kind <= ts.SyntaxKind.LastAssignment;
    }
    if (ts.isPrefixUnaryExpression(parent) || ts.isPostfixUnaryExpression(parent)) {
      return parent.operator === ts.SyntaxKind.PlusPlusToken || parent.operator === ts.SyntaxKind.MinusMinusToken;
    }
    return ts.isDeleteExpression(parent)
      || ((ts.isForOfStatement(parent) || ts.isForInStatement(parent)) && parent.initializer === node);
  }

  function isBindingWrite(node, properties) {
    for (let use = node; use.parent; use = use.parent) {
      if (isWriteTarget(use)) return true;
      const parent = use.parent;
      if (ts.isParenthesizedExpression(parent) || ts.isNonNullExpression(parent)
          || ts.isAsExpression(parent) || ts.isSatisfiesExpression(parent)
          || ts.isArrayLiteralExpression(parent) || ts.isObjectLiteralExpression(parent)
          || ts.isSpreadElement(parent) || ts.isSpreadAssignment(parent)
          || ts.isPropertyAssignment(parent) || ts.isShorthandPropertyAssignment(parent)
          || (properties && (ts.isPropertyAccessExpression(parent) || ts.isElementAccessExpression(parent))
            && parent.expression === use)) continue;
      break;
    }
    return false;
  }

  function propertyAccessName(expression) {
    const parent = expression.parent;
    if (ts.isPropertyAccessExpression(parent) && parent.expression === expression) return parent.name.text;
    if (ts.isElementAccessExpression(parent) && parent.expression === expression
        && ts.isStringLiteralLike(parent.argumentExpression)) return parent.argumentExpression.text;
  }

  function containsHook(node) {
    if (!ts.isCallExpression(node)) return false;
    const seen = new Set();
    const hook = value => /^use(?:[A-Z0-9]|$)/.test(value);
    function check(callee) {
      if (ts.isParenthesizedExpression(callee) || ts.isAsExpression(callee)
          || ts.isNonNullExpression(callee)) return check(callee.expression);
      if (ts.isPropertyAccessExpression(callee)) return hook(callee.name.text);
      if (ts.isElementAccessExpression(callee) && ts.isStringLiteral(callee.argumentExpression)) {
        return hook(callee.argumentExpression.text);
      }
      if (!ts.isIdentifier(callee)) return false;
      if (hook(callee.text)) return true;
      const binding = symbol(callee);
      if (!binding || seen.has(binding)) return false;
      seen.add(binding);
      return binding.declarations?.some(declaration => {
        if (ts.isImportSpecifier(declaration) || ts.isBindingElement(declaration)) {
          return hook((declaration.propertyName ?? declaration.name).text ?? "");
        }
        return ts.isVariableDeclaration(declaration) && declaration.initializer && check(declaration.initializer);
      });
    }
    return check(node.expression);
  }

  function definitionReads(body) {
    let output = false;
    visit(body, node => {
      if (node !== body && ts.isFunctionLike(node)) return false;
      if (isJSX(node)) output = true;
      if (ts.isCallExpression(node)) {
        const called = node.expression;
        if (ts.isIdentifier(called) && symbol(called)?.declarations?.some(declaration =>
          ts.isImportSpecifier(declaration) && (declaration.propertyName ?? declaration.name).text === "createElement"
          && isReact(declaration.parent.parent.parent))) output = true;
        if (ts.isPropertyAccessExpression(called) && called.name.text === "createElement"
            && reactNamespace().some(alias => symbol(alias) === symbol(called.expression))) output = true;
      }
    });
    return output;
  }

  function reactNamespace() {
    return ast.statements.filter(isReact).flatMap(statement => {
      const clause = statement.importClause;
      if (!clause || clause.isTypeOnly) return [];
      const imports = clause.namedBindings;
      return [clause.name, imports && ts.isNamespaceImport(imports) && imports.name].filter(Boolean);
    });
  }

  function componentBase() {
    for (const statement of ast.statements.filter(isReact)) {
      const clause = statement.importClause;
      const imports = clause?.namedBindings;
      if (clause?.isTypeOnly || !imports || !ts.isNamedImports(imports)) continue;
      const binding = imports.elements.find(item => !item.isTypeOnly
        && (item.propertyName ?? item.name).text === "Component");
      if (binding) return [binding.name.text, []];
    }
    const aliases = reactNamespace();
    if (aliases.length) return [aliases[0].text + ".Component", []];
    if (!ts.isExternalModule(ast) || [".cjs", ".cts"].includes(extension)) {
      fail("Use an ES module so the converted class can import React.Component.");
    }
    const alias = fresh("Component");
    const binding = alias === "Component" ? alias : "Component as " + alias;
    const first = ast.statements.find(statement => !(ts.isExpressionStatement(statement)
      && ts.isStringLiteral(statement.expression)));
    const insertion = begin(first ?? ast.statements[0]);
    return [alias, [[insertion, insertion, `import { ${binding} } from "react";${newline}`]]];
  }

  function bindingNames(binding, names = []) {
    if (ts.isIdentifier(binding)) names.push(binding);
    else for (const element of binding.elements) {
      if (ts.isBindingElement(element)) bindingNames(element.name, names);
    }
    return names;
  }

  function toClass(statement) {
    let component = statement;
    let nameNode = statement?.name;
    let annotation;
    if (statement && ts.isVariableStatement(statement)) {
      const { declarations, flags } = statement.declarationList;
      if (declarations.length !== 1 || !(flags & ts.NodeFlags.Const)) {
        fail("Convert a single React component declared with const.");
      }
      const declaration = declarations[0];
      nameNode = declaration.name;
      annotation = declaration.type;
      component = declaration.initializer;
      if (component && ts.isParenthesizedExpression(component)) component = component.expression;
      if (!component || (!ts.isArrowFunction(component) && !ts.isFunctionExpression(component))) {
        fail("Convert a React component declared directly as a function or arrow function.");
      }
      if (ts.isFunctionExpression(component) && component.name) {
        fail("Convert an anonymous function expression assigned to a React component name.");
      }
    } else if (!statement || !ts.isFunctionDeclaration(statement)) {
      fail("Place the caret inside a top-level React function component.");
    }
    if ((!nameNode && !hasModifier(statement, ts.SyntaxKind.DefaultKeyword))
        || (nameNode && (!ts.isIdentifier(nameNode) || !isComponentName(nameNode.text)))
        || !component.body || !definitionReads(component.body)) {
      fail("Convert a top-level component that returns JSX or calls React.createElement.");
    }
    if (component.asteriskToken || component.typeParameters?.length
        || statement.modifiers?.some(item => ![ts.SyntaxKind.ExportKeyword, ts.SyntaxKind.DefaultKeyword].includes(item.kind))
        || (component !== statement && component.modifiers?.length)) {
      fail("Async, generator, and generic components cannot be converted to classes.");
    }
    const parameter = component.parameters[0];
    if (component.parameters.length > 1 || (parameter
        && (parameter.dotDotDotToken || parameter.initializer || parameter.questionToken
          || parameter.modifiers?.length || parameter.name.getText(ast) === "this"))) {
      fail("Conversion requires at most one ordinary props parameter with no parameter default.");
    }
    let importedType;
    if (annotation) {
      const annotatedType = ts.isTypeReferenceNode(annotation) && annotation.typeName;
      const reactAlias = annotatedType && ts.isQualifiedName(annotatedType) && annotatedType.left;
      importedType = annotatedType && ts.isIdentifier(annotatedType)
        && symbol(annotatedType)?.declarations?.find(declaration =>
          ts.isImportSpecifier(declaration) && isReact(declaration.parent.parent.parent)
          && ["FC", "FunctionComponent"].includes((declaration.propertyName ?? declaration.name).text));
      if (!importedType
          && !(reactAlias && ["FC", "FunctionComponent"].includes(annotatedType.right.text)
            && reactNamespace().some(alias => symbol(alias) === symbol(reactAlias)))) {
        fail("Only React.FC and React.FunctionComponent variable type annotations can be retained.");
      }
      if ((annotation.typeArguments?.length ?? 0) > 1 || component.type) {
        fail("Simplify the function component signature before converting it.");
      }
    }
    const propsType = parameter?.type ?? annotation?.typeArguments?.[0];
    const args = parameter ? bindingNames(parameter.name) : [];
    const declarations = new Set(args);
    const references = new Map(args.map(arg => [symbol(arg), []]));
    const checkContext = node => {
      if (node.kind === ts.SyntaxKind.ThisKeyword || node.kind === ts.SyntaxKind.SuperKeyword
          || ts.isMetaProperty(node) || (ts.isIdentifier(node) && node.text === "arguments")) {
        fail("The component relies on its function invocation context.");
      }
      if (containsHook(node)) fail("The function component calls Hooks, which are unavailable in class components.");
      if (ts.isIdentifier(node) && inReferencePosition(node) && !declarations.has(node)) {
        references.get(referenceSymbol(node))?.push(node);
      }
    };
    if (parameter) visit(parameter.name, checkContext);
    visit(component.body, checkContext);
    const simpleParam = parameter && ts.isIdentifier(parameter.name);
    if (parameter && (simpleParam
      ? references.get(symbol(parameter.name)).some(use => propertyAccessName(use) === "ref")
      : ts.isObjectBindingPattern(parameter.name) && parameter.name.elements.some(element =>
        (element.propertyName ?? element.name).text === "ref"))) {
      fail("The component reads the reserved ref prop.");
    }
    const usedProps = parameter && (!simpleParam || references.get(symbol(parameter.name))?.length > 0);
    if (!javascript && usedProps && !propsType) {
      fail("Add an explicit props type before converting this TypeScript function component.");
    }
    if (parameter && args.some(arg => references.get(symbol(arg)).some(use => isBindingWrite(use, simpleParam)))) {
      fail("The function component reassigns or mutates a props binding.");
    }
    checkComponentUses(nameNode, statement, true);
    rejectScaffoldingComments(statement, component.body,
      [annotation, parameter?.name, parameter?.type, component.type].filter(Boolean));
    const [base, imports] = componentBase();
    const relative = component.type ? ": " + preserve(component.type) : "";
    const indentation = source.slice(source.lastIndexOf("\n", begin(statement) - 1) + 1, begin(statement));
    const indent = /^\s*$/.test(indentation) ? indentation : "";
    const inner = indent + "  ";
    const bodyIndent = inner + "  ";
    const binding = usedProps ? `${newline}${bodyIndent}const ${preserve(parameter.name)} = this.props;` : "";
    let body;
    if (ts.isBlock(component.body)) {
      const text = preserve(component.body);
      const bodyText = text.slice(1, -1);
      const bodyStart = /^\s*\r?\n/.test(bodyText) ? "" : newline + bodyIndent;
      body = `${binding}${bodyStart}${bodyText}${newline}${inner}`;
    } else {
      body = `${binding}${newline}${bodyIndent}return (${preserve(component.body)});${newline}${inner}`;
    }
    const name = nameNode ? " " + nameNode.text : "";
    const declaration = `${exported(statement)}class${name} extends ${base}${propsType ? "<" + preserve(propsType) + ">" : ""} {${newline}${inner}render()${relative} {${body}}${newline}${indent}}`;
    const oldTypeImport = importedType ? importsWithoutUnusedBinding(importedType, annotation) : [];
    return rewrite(0, source.length, [...imports, ...oldTypeImport, span(statement, declaration)]);
  }

  function selectedElement() {
    let selected;
    visit(ast, node => {
      if (begin(node) > start || end > node.end) return false;
      if (isJSX(node)) selected = node;
    });
    return selected;
  }

  function extract(statement) {
    if (!isComponentName(name)) fail("Enter a PascalCase name for the extracted component.");
    if (!statement) fail("Select a JSX element or place the caret inside one.");
    if (identifiers.has(name)) fail("That component name already appears in the active file.");
    const selected = selectedElement();
    if (!selected || (start !== end && (begin(selected) !== start || selected.end !== end))) {
      fail("Select one complete JSX element or fragment, or place the caret inside one.");
    }

    const opening = ts.isJsxElement(selected) ? selected.openingElement
      : ts.isJsxSelfClosingElement(selected) ? selected : undefined;
    const edits = [];
    let rootKey;
    for (const attribute of opening?.attributes.properties ?? []) {
      if (ts.isJsxSpreadAttribute(attribute)) {
        fail("Expand the selected element’s root prop spreads so its key can be preserved.");
      }
      if (attribute.name.getText(ast) === "key") {
        if (rootKey) fail("Remove duplicate key attributes before extracting JSX.");
        rootKey = attribute;
        const whitespace = /^\s*$/.test(source.slice(attribute.pos, begin(attribute)));
        edits.push([whitespace ? attribute.pos : begin(attribute), attribute.end, ""]);
      }
    }
    const captured = new Map();
    visit(selected, node => {
      if (node === rootKey) return false;
      if ([ts.SyntaxKind.ThisKeyword, ts.SyntaxKind.SuperKeyword, ts.SyntaxKind.AwaitExpression,
        ts.SyntaxKind.YieldExpression].includes(node.kind) || ts.isMetaProperty(node)
          || (ts.isIdentifier(node) && node.text === "arguments")) {
        fail("The JSX depends on the surrounding component’s invocation context.");
      }
      if (containsHook(node)) fail("The selected JSX calls a Hook.");
      if (ts.isJsxAttribute(node) && node.name.getText(ast) === "ref" && node.initializer) {
        const value = ts.isJsxExpression(node.initializer) ? node.initializer.expression : node.initializer;
        if (value && ts.isStringLiteralLike(value)) fail("Extract JSX that does not contain a legacy string ref.");
      }
      if (ts.isIdentifier(node) && inReferencePosition(node)) {
        const value = referenceSymbol(node);
        const declaration = value?.valueDeclaration ?? value?.declarations?.[0];
        if (!declaration || contains(selected, declaration)) return;
        let outer = declaration;
        while (outer.parent && outer.parent !== ast) outer = outer.parent;
        if (outer !== statement) return;
        if (declaration === statement || declaration.parent?.parent === statement) return;
        if (ts.isTypeParameterDeclaration(declaration) || ts.isTypeAliasDeclaration(declaration)
            || ts.isInterfaceDeclaration(declaration) || ts.isClassDeclaration(declaration)) {
          fail("The selected JSX depends on a local type. Move it to module scope and retry.");
        }
        let binding = declaration;
        while (ts.isBindingElement(binding)) binding = binding.parent.parent;
        if (ts.isVariableDeclaration(binding) && !(binding.parent.flags & ts.NodeFlags.Const)) {
          fail(`Use a const binding for "${node.text}" before extracting this JSX.`);
        }
        if (!ts.isVariableDeclaration(binding) && !ts.isParameter(binding)
            && !ts.isFunctionDeclaration(binding)) {
          fail(`The selected JSX depends on the local binding "${node.text}".`);
        }
        if (["key", "ref", "__self", "__source"].includes(node.text)) {
          fail(`Rename the local "${node.text}" binding before using it as a component prop.`);
        }
        captured.set(value, node);
      }
    });

    visit(statement, node => {
      if (ts.isIdentifier(node) && inReferencePosition(node) && captured.has(referenceSymbol(node))
          && isBindingWrite(node, false)) {
        fail(`The selected JSX depends on a reassigned binding "${node.text}".`);
      }
    });

    // A key is evaluated at the replacement site, where its original local bindings remain available.
    const original = rewrite(begin(selected), selected.end, edits);
    const values = [...captured.values()];
    const names = values.map(node => node.text);
    const typeOf = node => {
      const type = checker.getTypeAtLocation(node);
      const text = checker.typeToString(type, ast, ts.TypeFormatFlags.NoTruncation);
      if ((type.flags & ts.TypeFlags.Any && !type.aliasSymbol)
          || type.flags & (ts.TypeFlags.Unknown | ts.TypeFlags.TypeParameter)) {
        fail(`Add a concrete, module-scoped type for "${node.text}" before extracting this JSX.`);
      }
      const typeNode = checker.typeToTypeNode(type, ast, ts.NodeBuilderFlags.NoTruncation);
      if (!typeNode || text.length > 1024) fail(`Could not express the type of "${node.text}" as a prop.`);
      if (type.symbol?.declarations?.some(declaration => contains(statement, declaration)
        && !ts.isTypeLiteralNode(declaration) && !ts.isObjectLiteralExpression(declaration)
        && !ts.isFunctionDeclaration(declaration))) {
        fail(`Move the type of "${node.text}" to module scope before extracting this JSX.`);
      }
      return text;
    };
    const types = javascript || !names.length ? "" : `: { ${values.map(node =>
      `${node.text}: ${typeOf(node)}`).join("; ")} }`;
    const params = names.length ? `{ ${names.join(", ")} }${types}` : "";
    const props = names.map(value => ` ${value}={${value}}`).join("");
    const key = rootKey ? " " + preserve(rootKey) : "";
    const replacement = `<${name}${key}${props} />`;
    // Keep an end-of-line comment attached to the original declaration.
    const nextNewline = source.indexOf("\n", statement.end);
    const lineEnd = nextNewline === -1 ? source.length : nextNewline - (source[nextNewline - 1] === "\r" ? 1 : 0);
    const tail = source.slice(statement.end, lineEnd);
    const before = /^\s*(?:\/\/.*)?$/.test(tail) ? lineEnd : statement.end;
    const added = `${newline}${newline}function ${name}(${params}) {${newline}  return (${original});${newline}}${before === statement.end && tail.trim() ? newline : ""}`;
    return rewrite(0, source.length, [span(selected, replacement), [before, before, added]]);
  }

  const statement = targetStatement();
  const result = action === "toFunction" ? toFunction(statement)
    : action === "toClass" ? toClass(statement)
      : action === "extract" ? extract(statement) : fail("Unknown React refactoring.");
  const updated = parse(result);
  if (updated.parseDiagnostics.length) {
    fail("The change would introduce a syntax error. Simplify the component and retry.");
  }
  if (action === "extract" && !javascript) {
    const describe = diagnostic => ts.flattenDiagnosticMessageText(diagnostic.messageText, " ");
    const previous = new Map();
    for (const diagnostic of program.getSemanticDiagnostics(ast)) {
      const message = describe(diagnostic);
      previous.set(message, (previous.get(message) ?? 0) + 1);
    }
    for (const diagnostic of programFor(updated).getSemanticDiagnostics(updated)) {
      const message = describe(diagnostic);
      const count = previous.get(message) ?? 0;
      if (!count) fail("The extracted component would add a TypeScript error. " + message);
      previous.set(message, count - 1);
    }
  }
  return result;
}

try {
  const request = JSON.parse(fs.readFileSync(0, "utf8"));
  const file = path.resolve(request.root, request.file);
  const ts = loadTypeScript(file, request.root);
  const text = refactor({ ...request, file: file.split(path.sep).join("/") }, ts);
  process.stdout.write(JSON.stringify({ text }));
} catch (error) {
  process.stdout.write(JSON.stringify({
    error: error instanceof RangeError ? "The parser reached its nesting limit." : error.message,
  }));
}
