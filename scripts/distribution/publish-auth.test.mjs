import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const workflow = await readFile(
  new URL("../../.github/workflows/publish.yml", import.meta.url),
  "utf8",
);

test("npm passes the registry secret only to the gated publish step", () => {
  assert.match(
    workflow,
    /- name: Publish\n\s+if: steps\.release\.outputs\.publish == 'true'\n\s+env:\n\s+NODE_AUTH_TOKEN: \$\{\{ secrets\.NPM_TOKEN \}\}/u,
  );
  assert.equal(workflow.match(/secrets\.NPM_TOKEN/gu)?.length, 1);
  assert.match(workflow, /^\s+npm publish --access public$/mu);
});

const crates = await readFile(
  new URL("../../.github/workflows/publish-crates.yml", import.meta.url),
  "utf8",
);

test("crates.io passes the registry secret only to the tagged publish step", () => {
  assert.match(
    crates,
    /- name: Publish\n\s+if: env\.TAG != ''\n\s+env:\n\s+CARGO_REGISTRY_TOKEN: \$\{\{ secrets\.CARGO_REGISTRY_TOKEN \}\}/u,
  );
  assert.equal(crates.match(/secrets\.CARGO_REGISTRY_TOKEN/gu)?.length, 1);
  assert.match(crates, /^\s+cargo publish --locked$/mu);
});

test("a manual crates run publishes the tag it names and rehearses without one", () => {
  assert.match(crates, /workflow_dispatch:\n\s+inputs:\n\s+tag:/);
  assert.match(crates, /ref: \$\{\{ env\.TAG \|\| github\.ref \}\}/);
  assert.match(crates, /- name: Publish\n\s+if: env\.TAG != ''/);
});
