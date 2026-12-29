import { useMemo, useState } from "react";
import {
  SECURITY_REPORT,
  bugReportBody,
  bugReportUrl,
  operatingSystem,
  safeDiagnostics,
} from "../bugReport";
import { Dialog } from "./WalletLock";

type Props = {
  version: string;
  diagnostics: string;
  onClose: () => void;
};

export function BugReportDialog({ version, diagnostics, onClose }: Props) {
  const os = useMemo(() => operatingSystem(), []);
  const [includeDiagnostics, setIncludeDiagnostics] = useState(false);
  const extra = includeDiagnostics ? safeDiagnostics(diagnostics) : "";
  const preview = bugReportBody({
    version,
    os,
    diagnostics: extra || undefined,
  });

  function openIssue() {
    const url = bugReportUrl({
      version,
      os,
      diagnostics: extra || undefined,
    });
    window.open(url, "_blank", "noopener,noreferrer");
  }

  return (
    <Dialog label="Report a bug" className="ob-bug-dialog" onCancel={onClose}>
      <h2>Report a bug</h2>
      <p>This opens a new GitHub issue for OpenBazaar. The issue starts with the app version and your operating system. It does not include keys, backup words, passphrases, pairing codes, private addresses, or order details.</p>
      <p>If this is a security problem, do not open a public issue. <a className="ob-inline-link" href={SECURITY_REPORT} target="_blank" rel="noreferrer">Report it privately</a>.</p>
      <dl className="ob-bug-facts">
        <div><dt>App version</dt><dd>{version || "Unknown"}</dd></div>
        <div><dt>Operating system</dt><dd>{os}</dd></div>
      </dl>
      {diagnostics ? (
        <label className="ob-bug-optin">
          <input
            type="checkbox"
            checked={includeDiagnostics}
            onChange={(e) => setIncludeDiagnostics(e.target.checked)}
          />
          Include extra build details
        </label>
      ) : null}
      {includeDiagnostics && extra ? (
        <pre className="ob-bug-preview" tabIndex={0}>{extra}</pre>
      ) : null}
      <details className="ob-bug-preview-wrap">
        <summary>Show what will be sent</summary>
        <pre className="ob-bug-preview" tabIndex={0}>{preview}</pre>
      </details>
      <div className="ob-form-actions">
        <button type="button" className="ob-secondary" onClick={onClose}>Cancel</button>
        <button type="button" className="ob-primary" onClick={openIssue}>Open GitHub issue</button>
      </div>
    </Dialog>
  );
}
