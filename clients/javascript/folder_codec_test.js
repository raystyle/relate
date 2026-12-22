// A folder store that names its codec in relate.yaml (ADR-0896): the C ABI
// registers the installed codec extensions at its first path open, so the
// store opens with no codec argument — through the test-only `lines` codec
// (testing/relate-codec-fixture), built with cargo and installed under a
// temporary $XDG_CONFIG_HOME. It runs in its own process (`npm test`, CI),
// since the registry is resolved at the process's first path open.
"use strict";

const { Database, RelateError } = require("./index");
const assert = require("assert");
const { execFileSync } = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");

const repo = path.resolve(__dirname, "..", "..");

function builtLinesCodec() {
  const out = execFileSync(
    process.env.CARGO || "cargo",
    ["build", "-p", "relate-codec-fixture", "--bin", "lines-codec", "--message-format=json"],
    { cwd: repo, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }
  );
  for (const line of out.split("\n")) {
    if (!line) continue;
    const message = JSON.parse(line);
    if (message.reason === "compiler-artifact" && message.target.name === "lines-codec") {
      return message.executable;
    }
  }
  throw new Error("cargo reported no lines-codec executable");
}

const root = fs.mkdtempSync(path.join(os.tmpdir(), "relate-folder-codec-"));
const xdg = path.join(root, "xdg");
const pkg = path.join(xdg, "relate", "extensions", "lines-codec");
fs.mkdirSync(pkg, { recursive: true });
fs.copyFileSync(
  path.join(repo, "testing", "relate-codec-fixture", "package", "extension.json"),
  path.join(pkg, "extension.json")
);
fs.copyFileSync(builtLinesCodec(), path.join(pkg, "lines-codec"));
fs.chmodSync(path.join(pkg, "lines-codec"), 0o755);

function folder(name, codec) {
  const store = path.join(root, name);
  fs.mkdirSync(store);
  fs.writeFileSync(path.join(store, "relate.yaml"), `version: 1\nfolder:\n  codec: ${codec}\n`);
  fs.writeFileSync(path.join(store, "a.txt"), "alpha\n");
  return store;
}

const previousXdg = process.env.XDG_CONFIG_HOME;
process.env.XDG_CONFIG_HOME = xdg;
try {
  {
    const store = folder("declared", "{name: lines, version: '^0.1'}");
    const db = Database.open(store);
    const conn = db.connect();
    conn.query("MATCH (l:Line) SET l.text = 'ALPHA'");
    conn.close();
    db.close();
    assert.strictEqual(fs.readFileSync(path.join(store, "a.txt"), "utf8"), "ALPHA\n");

    const reopened = Database.open(store);
    const again = reopened.connect();
    assert.strictEqual(again.query("MATCH (l:Line) RETURN l.text AS text").single().text, "ALPHA");
    again.close();
    reopened.close();
  }

  {
    const store = folder("missing", "nowhere");
    assert.throws(
      () => Database.open(store),
      (e) => e instanceof RelateError && e.message.includes("folder codec 'nowhere' is not available")
    );
  }
} finally {
  if (previousXdg === undefined) delete process.env.XDG_CONFIG_HOME;
  else process.env.XDG_CONFIG_HOME = previousXdg;
  fs.rmSync(root, { recursive: true, force: true });
}

console.log("folder codec tests passed");
