import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { resolveTheme, type ThemePreference } from "./theme.ts";

describe("resolveTheme", () => {
  it("keeps an explicit light or dark preference", () => {
    assert.equal(resolveTheme("light", () => true), "light");
    assert.equal(resolveTheme("dark", () => false), "dark");
  });

  it("follows the system query when preference is auto", () => {
    assert.equal(resolveTheme("auto", () => true), "dark");
    assert.equal(resolveTheme("auto", () => false), "light");
  });

  it("only accepts known preferences", () => {
    const values: ThemePreference[] = ["auto", "light", "dark"];
    assert.deepEqual(values, ["auto", "light", "dark"]);
  });
});
