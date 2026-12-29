import assert from "node:assert/strict";
import { test } from "node:test";

import {
  BUG_TEMPLATE,
  ISSUES_NEW,
  SECURITY_REPORT,
  bugReportBody,
  bugReportLooksSafe,
  bugReportUrl,
  operatingSystem,
  safeDiagnostics,
} from "./bugReport.ts";

test("the operating system label is a short name, not a full user agent", () => {
  assert.equal(operatingSystem("Mozilla/5.0 (X11; Linux x86_64)", "Linux x86_64"), "Linux");
  assert.equal(operatingSystem("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", "MacIntel"), "macOS");
  assert.equal(operatingSystem("Mozilla/5.0 (Windows NT 10.0; Win64; x64)", "Win32"), "Windows");
  assert.equal(operatingSystem("Mozilla/5.0 (Linux; Android 14)", "Linux armv8l"), "Android");
  assert.equal(operatingSystem("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X)", "iPhone"), "iOS");
});

test("the prefilled issue includes version and OS and stays free of secrets", () => {
  const body = bugReportBody({
    version: "OpenBazaar 0.1.0-alpha.25 · abcdef0 · testnet4",
    os: "Linux",
  });
  assert.match(body, /## App version\nOpenBazaar 0\.1\.0-alpha\.25/);
  assert.match(body, /## Operating system\nLinux/);
  assert.match(body, new RegExp(SECURITY_REPORT.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")));
  assert.equal(bugReportLooksSafe(body), true);
  assert.doesNotMatch(body, /—/);
  assert.doesNotMatch(body, /\b[0-9a-f]{64}\b/i);
  assert.doesNotMatch(body, /\b[a-z2-7]{56}\.onion\b/i);
  assert.match(body, /does not include|Do not paste wallet seeds/);
});

test("optional diagnostics are shown only after they are stripped of private lines", () => {
  const cleaned = safeDiagnostics(
    [
      "OpenBazaar 0.1.0-alpha.25 · abcdef0 · testnet4",
      "App: 0.1.0-alpha.25 abcdef0 dev build 2026-12-29",
      "pairing token: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "seed phrase abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
      "Node: 0.1.0-alpha.25 abcdef0 testnet4",
    ].join("\n"),
  );
  assert.match(cleaned, /OpenBazaar 0\.1\.0-alpha\.25/);
  assert.doesNotMatch(cleaned, /pairing token/);
  assert.doesNotMatch(cleaned, /abandon abandon/);
  const withExtra = bugReportBody({
    version: "0.1.0-alpha.25",
    os: "macOS",
    diagnostics: cleaned,
  });
  assert.match(withExtra, /## Extra build details/);
  assert.equal(bugReportLooksSafe(withExtra), true);
});

test("the GitHub URL opens a new issue with the bug template", () => {
  const url = new URL(bugReportUrl({ version: "0.1.0-alpha.25", os: "Windows" }));
  assert.equal(`${url.origin}${url.pathname}`, ISSUES_NEW);
  assert.equal(url.searchParams.get("template"), BUG_TEMPLATE);
  assert.equal(url.searchParams.get("labels"), "bug");
  assert.match(url.searchParams.get("body") ?? "", /Windows/);
});
