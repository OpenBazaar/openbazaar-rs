import { compat, types as T } from "../deps.ts";

// Reads start9/stats.yaml, which docker_entrypoint.sh writes on every start.
export const properties: T.ExpectedExports.properties = compat.properties;
