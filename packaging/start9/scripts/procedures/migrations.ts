import { migrations, types as T } from "../deps.ts";

export const migration: T.ExpectedExports.migration = migrations.fromMapping(
  {
    // 0.0.24: first release, nothing to migrate.
  },
  "0.0.24",
);
