// A tiny language server for tests: `function name(` and `def name(` define a
// name, every other mention is a use. Names with a meaning of their own:
// `crash` ends the server, `hang` never gets an answer, `two` has two
// definitions, `outside` is defined in $FAKE_LSP_LIBRARY. Suggestions are the
// defined names that start with the typed letters, after $FAKE_LSP_DELAY ms.
const fs = require("fs");
const path = require("path");
const { fileURLToPath, pathToFileURL } = require("url");

const open = new Map(); // path -> text
const disk = new Map(); // path -> text, read again only when told of a change
let root = null;

const files = () => fs.readdirSync(root).filter((f) => /\.(js|py)$/.test(f)).map((f) => path.join(root, f));
const text = (file) => {
  if (open.has(file)) return open.get(file);
  if (!disk.has(file)) disk.set(file, fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "");
  return disk.get(file);
};
const place = (file, line, start, name) => ({
  uri: pathToFileURL(file).href,
  range: { start: { line, character: start }, end: { line, character: start + name.length } },
});
const mentions = (file, name) =>
  text(file).split("\n").flatMap((l, n) =>
    [...l.matchAll(new RegExp(`\\b${name}\\b`, "g"))].map((m) => ({
      defines: /(function|def) $/.test(l.slice(0, m.index)),
      place: place(file, n, m.index, name),
    })));

// Suggestions at a place, among them two that oxishell must leave out.
function suggest(file, { line, character }) {
  const before = text(file).split("\n")[line].slice(0, character);
  if (/\.\w*$/.test(before)) return [{ label: "alpha", kind: 2 }, { label: "beta", kind: 5 }];
  const typed = /[\w$]*$/.exec(before)[0];
  // TypeScript lists the half-typed word itself, as text.
  const echo = file.endsWith(".js") && typed ? [{ label: typed, kind: 1 }] : [];
  const names = files().flatMap((f) => [...text(f).matchAll(/(?:function|def) ([\w$]+)/g)].map((m) => m[1]));
  const start = { line, character: 0 };
  return [
    ...echo,
    ...[...new Set(names)].filter((n) => n.startsWith(typed)).map((label) => ({ label, kind: 3 })),
    { label: typed + "Import", additionalTextEdits: [{ range: { start, end: start }, newText: "import" }] },
    ...(before === typed ? [] : [{ label: typed + "Edit", textEdit: { range: { start, end: { line, character } }, newText: "x" } }]),
  ];
}

function answer(method, params) {
  if (method === "completionItem/resolve")
    return { ...params, documentation: { kind: "markdown", value: "```js\nfunction " + params.label + "()\n```\n---\nAbout `" + params.label + "`." } };
  if (method === "initialize") {
    root = params.rootUri && fileURLToPath(params.rootUri);
    return { capabilities: {} };
  }
  const file = fileURLToPath(params.textDocument.uri);
  if (method === "textDocument/completion") return { isIncomplete: true, items: suggest(file, params.position) };
  const line = text(file).split("\n")[params.position.line];
  const word = [...line.matchAll(/\w+/g)].find(
    (m) => m.index <= params.position.character && params.position.character <= m.index + m[0].length);
  if (!word) return null;
  const name = word[0];
  if (name === "crash") process.exit(1);
  if (name === "hang") return undefined;
  const sources = name === "outside" ? [process.env.FAKE_LSP_LIBRARY] : files();
  const all = sources.flatMap((f) => mentions(f, name));
  const defs = all.filter((m) => m.defines).map((m) => m.place);
  if (method === "textDocument/definition") return defs.length ? defs : null;
  if (method === "textDocument/references") return all.filter((m) => !m.defines).map((m) => m.place);
  if (method === "textDocument/hover" && defs.length)
    return { contents: { kind: "markdown", value: "```js\nfunction " + name + "()\n```\n---\nAbout `" + name + "`." } };
  return null;
}

function receive({ id, method, params }) {
  const doc = params && params.textDocument;
  if (method === "textDocument/didOpen") open.set(fileURLToPath(doc.uri), doc.text);
  else if (method === "textDocument/didChange") open.set(fileURLToPath(doc.uri), params.contentChanges[0].text);
  else if (method === "textDocument/didClose") open.delete(fileURLToPath(doc.uri));
  else if (method === "workspace/didChangeWatchedFiles")
    for (const c of params.changes) disk.delete(fileURLToPath(c.uri));
  else if (id !== undefined && method) {
    const result = answer(method, params);
    if (result === undefined) return;
    const body = JSON.stringify({ jsonrpc: "2.0", id, result });
    const send = () => process.stdout.write(`Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
    if (method === "textDocument/completion" && process.env.FAKE_LSP_DELAY) setTimeout(send, +process.env.FAKE_LSP_DELAY);
    else send();
  }
}

let buffer = Buffer.alloc(0);
process.stdin.on("data", (chunk) => {
  buffer = Buffer.concat([buffer, chunk]);
  for (;;) {
    const end = buffer.indexOf("\r\n\r\n");
    if (end < 0) return;
    const length = Number(/Content-Length: (\d+)/i.exec(buffer.subarray(0, end).toString())[1]);
    if (buffer.length < end + 4 + length) return;
    const body = buffer.subarray(end + 4, end + 4 + length).toString();
    buffer = buffer.subarray(end + 4 + length);
    receive(JSON.parse(body));
  }
});
process.stdin.on("end", () => process.exit(0));
