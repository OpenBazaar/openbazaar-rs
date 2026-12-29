import { compat, types as T } from "../deps.ts";

export const getConfig: T.ExpectedExports.getConfig = compat.getConfig({
  "tor-address": {
    name: "Setup page Tor address",
    description: "The Tor address of the Setup page interface.",
    type: "pointer",
    subtype: "package",
    "package-id": "openbazaar",
    target: "tor-address",
    interface: "main",
  },
  "lan-address": {
    name: "Setup page LAN address",
    description: "The LAN address of the Setup page interface.",
    type: "pointer",
    subtype: "package",
    "package-id": "openbazaar",
    target: "lan-address",
    interface: "main",
  },
  "vault-passphrase": {
    type: "string",
    name: "Vault passphrase",
    description:
      "Seals the node's keys, orders, and paired devices on disk. Leave empty to have one generated. Used only on the first start: the vault keeps the passphrase it was sealed with, which Properties shows, and a later change here is ignored.",
    warning:
      "Only the first start uses this value. Changing it afterwards does not re-seal the vault.",
    nullable: true,
    masked: true,
    copyable: true,
    pattern: "^[^\\r\\n]{12,}$",
    "pattern-description": "At least 12 characters on one line.",
  },
});
