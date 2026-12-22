// Run with `pnpm test` (Node's own runner; Node strips the types).
import assert from "node:assert/strict";
import { test } from "node:test";
import { envField, keyFields, keyProblem, sameUrl, urlField } from "../src/providerKey.ts";

const form = (over) => ({
  mode: "env",
  savedEnv: "OLD_API_KEY",
  typedEnv: null,
  pasted: "",
  hadSavedKey: false,
  urlChanged: false,
  ...over,
});

test("a saved variable is never sent to a changed URL unless named again", () => {
  const moved = form({ urlChanged: true });
  assert.equal(envField(moved), "", "the field must not show it as if it were chosen");
  assert.deepEqual(keyFields(moved), {});
  assert.match(keyProblem(moved), /OLD_API_KEY was saved for the old one/);

  const named = form({ urlChanged: true, typedEnv: "OLD_API_KEY" });
  assert.deepEqual(keyFields(named), { api_key_env: "OLD_API_KEY" });
  assert.equal(keyProblem(named), null);
});

test("an untouched form changes nothing", () => {
  assert.equal(envField(form()), "OLD_API_KEY", "typing the old URL back restores it");
  assert.deepEqual(keyFields(form()), {});
  assert.equal(keyProblem(form()), null);
  const pasted = form({ mode: "paste", savedEnv: "", hadSavedKey: true });
  assert.deepEqual(keyFields(pasted), {});
  assert.equal(keyProblem(pasted), null);
});

test("a changed URL says why the pasted key is needed again", () => {
  const moved = form({ mode: "paste", savedEnv: "", hadSavedKey: true, urlChanged: true });
  assert.match(keyProblem(moved), /base URL changed/);
  assert.deepEqual(keyFields({ ...moved, pasted: "k" }), { api_key: "k" });
});

test("new names, bad names and no key", () => {
  assert.deepEqual(keyFields(form({ typedEnv: " $NEW_API_KEY " })), { api_key_env: "NEW_API_KEY" });
  assert.match(keyProblem(form({ typedEnv: "sk-proj-1" })), /letters, digits/);
  assert.match(keyProblem(form({ typedEnv: "" })), /Enter the environment variable/);
  assert.deepEqual(keyFields(form({ mode: "none" })), { api_key: "" });
  assert.deepEqual(keyFields(form({ mode: "none", savedEnv: "" })), {});
});

test("an untouched URL is left out of a save, unless a key goes with it", () => {
  const url = " https://a.example/v1 ";
  const sent = { base_url: "https://a.example/v1" };
  assert.deepEqual(urlField(url, form(), true), {});
  assert.deepEqual(urlField(url, form({ urlChanged: true }), true), sent);
  assert.deepEqual(urlField(url, form({ mode: "paste", pasted: "k" }), true), sent);
  assert.deepEqual(urlField(url, form(), false), sent, "a new provider needs one");
});

test("a trailing slash is the same URL", () => {
  assert.ok(sameUrl("https://a.example/v1", " https://a.example/v1/ "));
  assert.ok(!sameUrl("https://a.example/v1", "https://b.example/v1"));
});
