"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { createRequire } = require("node:module");

function fail(message) {
  throw new Error(message);
}

function loadTypeScript(file, root) {
  for (const local of [createRequire(file), createRequire(path.join(root, "__sill_generate__.cjs"))]) {
    let candidate;
    try {
      candidate = local.resolve("typescript");
    } catch (error) {
      if (error.code !== "MODULE_NOT_FOUND") throw error;
      continue;
    }
    return { ts: local(candidate), lib: path.dirname(fs.realpathSync(candidate)) };
  }
  fail("Install the TypeScript package in this project and retry code generation.");
}

function inDirectory(directory, file) {
  const relative = path.relative(directory, file);
  return relative !== ".." && !relative.startsWith(".." + path.sep) && !path.isAbsolute(relative);
}

function projectReader(root, lib) {
  const cached = new Map();
  let bytes = 0;
  let files = 0;
  function permits(filename) {
    return inDirectory(root, filename) || inDirectory(lib, filename);
  }
  function readFile(file) {
    if (!permits(file)) return undefined;
    if (cached.has(file)) return cached.get(file);
    let text;
    try {
      const resolved = fs.realpathSync(file);
      if (!permits(resolved)) return undefined;
      const stat = fs.statSync(resolved);
      if (!stat.isFile()) return undefined;
      if (files >= 128 || stat.size > 2 * 1024 * 1024 || bytes + stat.size > 12 * 1024 * 1024) {
        fail("The referenced TypeScript files exceed the generation size limit.");
      }
      text = fs.readFileSync(resolved, "utf8");
      files++;
      bytes += stat.size;
    } catch (error) {
      if (!["ENOENT", "ENOTDIR", "EACCES", "EPERM"].includes(error.code)) throw error;
    }
    cached.set(file, text);
    return text;
  }
  return { permits, readFile };
}

function getOptions(ts, file, root, readFile) {
  const defaults = {
    allowJs: true,
    checkJs: false,
    jsx: ts.JsxEmit.Preserve,
    target: ts.ScriptTarget.ES2022,
    module: ts.ModuleKind.ESNext,
    moduleResolution: ts.ModuleResolutionKind.Bundler,
  };
  let directory = path.dirname(file);
  while (inDirectory(root, directory)) {
    const config = path.join(directory, "tsconfig.json");
    const fileText = readFile(config);
    if (fileText !== undefined) {
      const { config: contents, error } = ts.parseConfigFileTextToJson(config, fileText);
      if (error) fail("Fix the TypeScript project configuration before generating members.");
      const parsed = ts.parseJsonConfigFileContent(contents, {
        useCaseSensitiveFileNames: ts.sys.useCaseSensitiveFileNames,
        fileExists: file => readFile(file) !== undefined,
        readFile,
        readDirectory: () => [],
      }, directory, defaults, config);
      if (parsed.errors.some(item => item.code !== 18003)) {
        fail("Fix the TypeScript project configuration before generating members.");
      }
      return { ...parsed.options, allowJs: true, noEmit: true, plugins: [] };
    }
    const parent = path.dirname(directory);
    if (parent === directory) break;
    directory = parent;
  }
  return { ...defaults, types: [], noEmit: true };
}

function typescriptProject(ts, request, lib, newline) {
  const { root, file } = request;
  const { readFile, permits } = projectReader(root, lib);
  const options = getOptions(ts, file, root, readFile);
  return source => ts.createLanguageService({
    getCompilationSettings: () => options,
    getScriptFileNames: () => [file],
    getScriptVersion: () => "0",
    getScriptSnapshot: name => {
      const text = name === file ? source : readFile(name);
      return text === undefined ? undefined : ts.ScriptSnapshot.fromString(text);
    },
    getCurrentDirectory: () => root,
    getDefaultLibFileName: config => ts.getDefaultLibFilePath(config),
    fileExists: name => (name === file || (permits(name) && ts.sys.fileExists(name))),
    directoryExists: name => permits(name) && ts.sys.directoryExists(name),
    readFile: name => name === file ? source : readFile(name),
    readDirectory: () => [],
    getNewLine: () => newline,
    useCaseSensitiveFileNames: () => ts.sys.useCaseSensitiveFileNames,
  });
}

function generate(request, ts, lib) {
  const { action, file, source } = request;
  const newline = source.includes("\r\n") ? "\r\n" : "\n";
  const javascript = /\.[cm]?jsx?$/.test(file);
  const kind = javascript ? ts.ScriptKind.JSX
    : file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS;
  const parse = text => ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, kind);
  const tree = parse(source);
  if (tree.parseDiagnostics.length) {
    fail("Fix syntax errors before generating members.");
  }
  const selected = source.slice(request.start, request.end);
  const start = request.start + selected.length - selected.trimStart().length;
  const end = start + selected.trim().length;
  const location = nearestClass(tree, start, end);
  if (!location || modifier(location, ts.SyntaxKind.DeclareKeyword) || /\.d\.[cm]?ts$/.test(file)) {
    fail("Place the caret inside a concrete JavaScript or TypeScript class declaration.");
  }
  const serviceFor = (!javascript || action === "delegate" || location.heritageClauses?.length)
    ? typescriptProject(ts, request, lib, newline) : undefined;
  if (action === "implement") return implement(location, serviceFor);

  const service = serviceFor?.(source);
  const program = service?.getProgram();
  const currentTree = program?.getSourceFile(file) ?? tree;
  const record = nearestClass(currentTree, start, end);
  const checker = program?.getTypeChecker();
  const getText = node => node.getText(currentTree);
  const declarations = record.members.filter(member => ts.isPropertyDeclaration(member)
    && !modifier(member, ts.SyntaxKind.StaticKeyword)
    && !modifier(member, ts.SyntaxKind.DeclareKeyword)
    && !modifier(member, ts.SyntaxKind.AbstractKeyword)
    && (ts.isIdentifier(member.name) || ts.isPrivateIdentifier(member.name)));
  const touched = declarations.filter(field => start === end
    ? field.getStart(currentTree) <= start && start <= field.end
    : field.getStart(currentTree) < end && start < field.end);
  const fields = touched.length ? touched : declarations;
  const { indent, bodyIndent, unit } = indents(currentTree, record);
  const memberNames = new Set(record.members.filter(member => member.name).map(member => {
    return ts.isIdentifier(member.name) || ts.isPrivateIdentifier(member.name)
      || ts.isStringLiteral(member.name) ? member.name.text : undefined;
  }));
  const existingType = checker?.getTypeAtLocation(record);
  for (const member of existingType?.getProperties() ?? []) memberNames.add(member.getName());
  const members = action === "constructor" ? constructor()
    : action === "delegate" ? delegates()
    : accessors();
  service?.dispose();
  const tail = record.end - 1;
  const offset = source.lastIndexOf("\n", tail) + 1;
  const separateLine = /^[\t ]*$/.test(source.slice(offset, tail));
  const classIndent = lineIndent(source, record.getStart(currentTree));
  const before = separateLine && source[offset - 1] === "\n" ? offset : tail;
  const prefix = separateLine && before === offset ? "" : newline;
  const block = prefix + members.join(newline + newline) + newline + (separateLine ? "" : classIndent);
  const after = source.slice(0, before) + block + source.slice(before);
  if (parse(after).parseDiagnostics.length) fail("The generated members would create invalid source.");
  if (!javascript) checkNewDiagnostics(after);
  return after;

  function nearestClass(root, low, high) {
    let found;
    function descend(node) {
      if (node.getStart(root) > low || node.end < high) return;
      if (ts.isClassDeclaration(node) || ts.isClassExpression(node)) found = node;
      ts.forEachChild(node, descend);
    }
    descend(root);
    return found;
  }

  function modifier(node, keyword) {
    return node.modifiers?.some(item => item.kind === keyword);
  }

  function lineIndent(text, index) {
    return text.slice(text.lastIndexOf("\n", index - 1) + 1, index).match(/^[\t ]*/)[0];
  }

  function indents(root, node) {
    const outer = lineIndent(root.text, node.getStart(root));
    const text = root.text;
    const first = node.members.find(member => lineIndent(text, member.getStart(root)).length > outer.length);
    const unit = first ? lineIndent(text, first.getStart(root)).slice(outer.length)
      : /\n\t/.test(text) ? "\t" : "  ";
    return { indent: outer + unit, bodyIndent: outer + unit + unit, unit };
  }

  function fieldName(field) {
    return field.name.text.replace(/^#/, "");
  }

  function reference(field) {
    return "this." + field.name.text;
  }

  function fieldType(field, optional = false) {
    if (javascript) return "";
    let value = field.type ? getText(field.type) : undefined;
    if (!value && ts.isPrivateIdentifier(field.name)) {
      value = field.initializer ? checker.typeToString(checker.getTypeAtLocation(field))
        : "unknown";
    }
    value ??= "typeof " + reference(field);
    if (optional && field.type && field.questionToken) value = "(" + value + ") | undefined";
    return ": " + value;
  }

  function constructor() {
    if (record.members.some(ts.isConstructorDeclaration)) {
      fail("This class already has a constructor.");
    }
    if (record.heritageClauses?.some(item => item.token === ts.SyntaxKind.ExtendsKeyword)) {
      fail("Use a base class or add a constructor that passes the required arguments to super.");
    }
    if (touched.length === 0 && declarations.length === 0 && record.members.some(ts.isPropertyDeclaration)) {
      fail("Select ordinary named instance fields to initialize.");
    }
    const args = [];
    const body = [];
    const assigned = new Set();
    const ordered = [...fields].sort((a, b) => Number(!!a.initializer) - Number(!!b.initializer));
    for (const field of ordered) {
      let name = fieldName(field);
      if (!/^[A-Za-z_$][\w$]*$/.test(name) || ["arguments", "eval", "undefined", "await", "yield"].includes(name)) {
        fail("Choose fields whose names can be used as constructor parameters.");
      }
      if (assigned.has(name)) name = "_" + name;
      while (assigned.has(name)) name = "_" + name;
      assigned.add(name);
      args.push(name + (!javascript && field.initializer ? "?" : "") + fieldType(field));
      const assignment = reference(field) + " = " + name + ";";
      body.push(field.initializer
        ? `${bodyIndent}if (${name} !== undefined) {${newline}${bodyIndent}${unit}${assignment}${newline}${bodyIndent}}`
        : bodyIndent + assignment);
    }
    return [
      `${indent}constructor(${args.join(", ")}) {${body.length ? newline + body.join(newline) + newline + indent : ""}}`
    ];
  }

  function accessors() {
    if (fields.length === 0) fail("Place the caret on a declared instance field.");
    const results = [];
    for (const field of fields) {
      const name = fieldName(field);
      const suffix = name[0].toUpperCase() + name.slice(1);
      const getter = "get" + suffix;
      const setter = "set" + suffix;
      if (action !== "setter" && !memberNames.has(getter)) {
        results.push(`${indent}${getter}() {${newline}${bodyIndent}return ${reference(field)};${newline}${indent}}`);
        memberNames.add(getter);
      }
      if (action !== "getter" && !memberNames.has(setter) && !modifier(field, ts.SyntaxKind.ReadonlyKeyword)) {
        results.push(`${indent}${setter}(value${fieldType(field, true)}) {${newline}${bodyIndent}${reference(field)} = value;${newline}${indent}}`);
        memberNames.add(setter);
      }
    }
    if (!results.length) fail("The selected fields already have these accessors or are read-only.");
    return results;
  }

  function delegates() {
    if (touched.length !== 1) fail("Place the caret on a single typed or initialized delegate field.");
    const field = touched[0];
    const type = checker.getNonNullableType(checker.getTypeAtLocation(field));
    if (field.questionToken || checker.getTypeAtLocation(field) !== type) {
      fail("Choose a delegate field whose type is always present.");
    }
    const printer = ts.createPrinter({ newLine: newline === "\n" ? ts.NewLineKind.LineFeed : ts.NewLineKind.CarriageReturnLineFeed });
    const output = [];
    for (const method of type.getProperties()) {
      const name = method.getName();
      if (!/^[A-Za-z_$][\w$]*$/.test(name) || memberNames.has(name) || name === "constructor"
          || method.flags & ts.SymbolFlags.Optional) continue;
      const methodType = checker.getTypeOfSymbolAtLocation(method, field);
      const signatures = methodType.getCallSignatures();
      const declarations = method.getDeclarations() ?? [];
      if (signatures.length !== 1 || declarations.some(declaration =>
        modifier(declaration, ts.SyntaxKind.PrivateKeyword) || modifier(declaration, ts.SyntaxKind.ProtectedKeyword)
      )) continue;
      const signature = signatures[0];
      if (signature.thisParameter) continue;
      let params = "...args";
      let args = "...args";
      let generics = "";
      let typeArgs = "";
      if (!javascript) {
        const node = checker.signatureToSignatureDeclaration(
          signature, ts.SyntaxKind.MethodDeclaration, record, ts.NodeBuilderFlags.NoTruncation
        );
        if (!node || node.parameters.some(parameter => !ts.isIdentifier(parameter.name))) continue;
        const print = value => printer.printNode(ts.EmitHint.Unspecified, value, currentTree);
        params = node.parameters.map(print).join(", ");
        args = node.parameters.map(param => (param.dotDotDotToken ? "..." : "") + param.name.text).join(", ");
        if (node.typeParameters?.length) {
          generics = "<" + node.typeParameters.map(print).join(", ") + ">";
          typeArgs = "<" + node.typeParameters.map(param => param.name.text).join(", ") + ">";
        }
      }
      output.push(`${indent}${name}${generics}(${params}) {${newline}${bodyIndent}return ${reference(field)}.${name}${typeArgs}(${args});${newline}${indent}}`);
    }
    if (!output.length) fail("No new public methods with supported signatures were found on this delegate.");
    return output;
  }

  function checkNewDiagnostics(changed) {
    const before = serviceFor(source);
    const after = serviceFor(changed);
    const key = diagnostic => diagnostic.code + ": " + ts.flattenDiagnosticMessageText(diagnostic.messageText, newline);
    try {
      const counts = new Map();
      for (const diagnostic of before.getSemanticDiagnostics(file)) {
        const item = key(diagnostic);
        counts.set(item, (counts.get(item) ?? 0) + 1);
      }
      for (const diagnostic of after.getSemanticDiagnostics(file)) {
        const item = key(diagnostic);
        const previous = counts.get(item) ?? 0;
        if (!previous) fail("The generated members would introduce a TypeScript error. " + item);
        counts.set(item, previous - 1);
      }
    } finally {
      before.dispose();
      after.dispose();
    }
  }

  function implement(target, makeService) {
    if (!target.heritageClauses?.length) {
      fail("Choose a TypeScript class that implements an interface or extends an abstract class.");
    }
    let text = source;
    let marker = target.getStart(tree);
    const existing = new Set(target.members.map(member => member.name?.getText(tree)));
    const supported = new Set([
      "fixClassIncorrectlyImplementsInterface",
      "fixClassDoesntImplementInheritedAbstractMember",
    ]);
    const format = {
      indentSize: 2,
      tabSize: 2,
      convertTabsToSpaces: true,
      newLineCharacter: newline,
      insertSpaceAfterCommaDelimiter: true,
      insertSpaceBeforeAndAfterBinaryOperators: true,
      insertSpaceAfterKeywordsInControlFlowStatements: true,
      insertSpaceAfterOpeningAndBeforeClosingNonemptyBraces: true,
      semicolons: ts.SemicolonPreference.Insert,
    };
    for (let count = 0; count < 24; count++) {
      const service = makeService(text);
      let changes;
      let activeTree;
      let node;
      let strictProperties;
      try {
        const program = service.getProgram();
        const compilerOptions = program.getCompilerOptions();
        strictProperties = compilerOptions.strictPropertyInitialization ?? compilerOptions.strict;
        activeTree = program.getSourceFile(file);
        node = nearestClass(activeTree, marker, marker);
        if (!node) fail("The class changed while generating its members.");
        const { unit } = indents(activeTree, node);
        format.indentSize = unit.includes("\t") ? format.tabSize : unit.length;
        format.convertTabsToSpaces = !unit.includes("\t");
        const header = [node.getStart(activeTree), node.members.pos];
        const candidates = service.getSemanticDiagnostics(file).filter(diagnostic =>
          header[0] <= diagnostic.start && diagnostic.start < header[1]
        );
        for (const diagnostic of candidates) {
          const fixes = service.getCodeFixesAtPosition(
            file, diagnostic.start, diagnostic.start + diagnostic.length,
            [diagnostic.code], format, {}
          );
          changes = fixes.find(fix => supported.has(fix.fixName))?.changes;
          if (changes?.length) break;
        }
      } finally {
        service.dispose();
      }
      if (!changes?.length) {
        if (text === source) fail("No missing members could be resolved for this class. Check its interface and base types.");
        const closing = node.end - 1;
        if (text.slice(text.lastIndexOf("\n", closing) + 1, closing).trim()) {
          text = text.slice(0, closing) + newline + lineIndent(text, marker) + text.slice(closing);
        }
        if (strictProperties) {
          const generatedFields = node.members.filter(member => ts.isPropertyDeclaration(member)
            && member.type && !member.questionToken && !member.exclamationToken && !member.initializer
            && !modifier(member, ts.SyntaxKind.DeclareKeyword)
            && !existing.has(member.name.getText(activeTree)));
          for (const field of generatedFields.reverse()) {
            text = text.slice(0, field.name.end) + "!" + text.slice(field.name.end);
          }
        }
        if (parse(text).parseDiagnostics.length) fail("The generated members would create invalid TypeScript.");
        checkNewDiagnostics(text);
        return text;
      }
      if (changes.some(change => change.fileName !== file || change.isNewFile)) {
        fail("TypeScript requested changes outside this file.");
      }
      const edits = changes.flatMap(change => change.textChanges).sort((a, b) => b.span.start - a.span.start);
      const previous = text;
      for (const edit of edits) {
        const { start, length } = edit.span;
        if (start + length <= marker) marker += edit.newText.length - length;
        text = text.slice(0, start) + edit.newText + text.slice(start + length);
      }
      if (previous === text) fail("TypeScript did not produce any new members.");
    }
    fail("This class has too many missing members to generate in one operation.");
  }
}

try {
  const request = JSON.parse(fs.readFileSync(0, "utf8"));
  const { ts, lib } = loadTypeScript(request.file, request.root);
  process.stdout.write(JSON.stringify({ text: generate(request, ts, lib) }));
} catch (error) {
  process.stdout.write(JSON.stringify({ error: error.message }));
}
