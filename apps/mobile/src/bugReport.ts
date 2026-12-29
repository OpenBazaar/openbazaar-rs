// Public bug reports: GitHub issue URL with non-sensitive context only.
// Never put keys, seeds, passphrases, pairing tokens, onion addresses, order
// data, or logs into the prefilled body.

export const ISSUES_NEW = "https://github.com/OpenBazaar/openbazaar-rs/issues/new";
export const BUG_TEMPLATE = "bug_report.md";
export const SECURITY_REPORT =
  "https://github.com/OpenBazaar/openbazaar-rs/security/advisories/new";
export const SECURITY_DOC =
  "https://github.com/OpenBazaar/openbazaar-rs/blob/main/SECURITY.md";

const SECRET_LINE = [
  /^[a-z]+(?: [a-z]+){11,23}$/i, // a line that is only a seed phrase
  /\b[0-9a-f]{64}\b/i, // pairing tokens and raw keys
  /\b[a-z2-7]{56}\.onion\b/i,
  /\bxprv[a-zA-Z0-9]+\b/,
  /\b(mnemonic|passphrase|pairing token|seed phrase)\s*[:=]/i,
];

const SECRET_ANY = [
  /\b[0-9a-f]{64}\b/i,
  /\b[a-z2-7]{56}\.onion\b/i,
  /\bxprv[a-zA-Z0-9]+\b/,
];

export type BugReportContext = {
  version: string;
  os: string;
  diagnostics?: string;
};

export function operatingSystem(
  ua = typeof navigator === "undefined" ? "" : navigator.userAgent,
  platform = typeof navigator === "undefined" ? "" : navigator.platform,
): string {
  const text = `${ua} ${platform}`.toLowerCase();
  if (text.includes("android")) return "Android";
  if (/iphone|ipad|ipod/.test(text)) return "iOS";
  if (text.includes("mac")) return "macOS";
  if (text.includes("win")) return "Windows";
  if (text.includes("linux")) return "Linux";
  if (platform) return platform;
  return "Unknown";
}

export function safeDiagnostics(text: string): string {
  return text
    .split("\n")
    .filter((line) => !SECRET_LINE.some((pattern) => pattern.test(line.trim())))
    .join("\n")
    .trim();
}

export function bugReportBody(context: BugReportContext): string {
  const lines = [
    "Do not paste wallet seeds, passphrases, pairing tokens, onion addresses, order details, or logs that contain private information.",
    "",
    "If this is a security issue, stop and report it privately:",
    SECURITY_REPORT,
    "",
    "## What happened",
    "",
    "",
    "## What you expected",
    "",
    "",
    "## Steps to reproduce",
    "",
    "",
    "## App version",
    context.version || "Unknown",
    "",
    "## Operating system",
    context.os || "Unknown",
  ];
  const extra = context.diagnostics ? safeDiagnostics(context.diagnostics) : "";
  if (extra) {
    lines.push("", "## Extra build details", extra);
  }
  return lines.join("\n");
}

export function bugReportUrl(context: BugReportContext): string {
  const params = new URLSearchParams({
    template: BUG_TEMPLATE,
    labels: "bug",
    title: "",
    body: bugReportBody(context),
  });
  return `${ISSUES_NEW}?${params.toString()}`;
}

export function bugReportLooksSafe(body: string): boolean {
  return !SECRET_ANY.some((pattern) => pattern.test(body));
}
