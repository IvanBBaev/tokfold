"use strict";

// Pins the parts of `.github/workflows/release.yml` that trusted publishing
// depends on. They are text checks: the workflow is dispatched by hand, so an
// edit that breaks one of these would otherwise first show up in a release.

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const WORKFLOW = path.join(__dirname, "..", "..", ".github", "workflows", "release.yml");

// Comments explain the settings that must not be there, so they are dropped.
const code = fs
  .readFileSync(WORKFLOW, "utf8")
  .split(/\r?\n/)
  .filter((line) => !/^\s*#/.test(line))
  .join("\n");

test("the release workflow uses no stored token", () => {
  assert.doesNotMatch(code, /\bsecrets\b/);
  assert.doesNotMatch(code, /NPM_TOKEN|NODE_AUTH_TOKEN|_authToken/);
  // setup-node writes an .npmrc with a placeholder token when this is set.
  assert.doesNotMatch(code, /registry-url/);
});

test("only the publish job can mint an OIDC token", () => {
  assert.equal(code.match(/id-token:/g)?.length, 1);
  const publish = code.slice(code.indexOf("\n  publish:\n"));
  assert.match(publish, /^    permissions:\n      contents: read\n      id-token: write$/m);
});

test("a real publish asks for provenance, and a rehearsal is a dry run", () => {
  const uploads = code.match(/run_npm "\$dir" publish .*/g);
  assert.equal(uploads?.length, 2);
  assert.match(uploads[0], /--ignore-scripts --dry-run$/);
  assert.match(uploads[1], /--ignore-scripts --provenance; then$/);
  assert.doesNotMatch(code, /npm publish --|npm publish \$/);
});
