import { migrations, types as T } from "../deps.ts";

export const migration: T.ExpectedExports.migration = migrations.fromMapping(
  {
    // 0.0.24: first release, nothing to migrate.
    // 0.0.25: bump to ob-node 0.1.0-alpha.25; no config changes.
    // 0.0.26: bump to ob-node 0.1.0-alpha.26; home node starts on mainnet.
  },
  "0.0.26",
);
