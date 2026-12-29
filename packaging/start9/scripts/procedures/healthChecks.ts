import { catchError, checkWebUrl, types as T } from "../deps.ts";

export const health: T.ExpectedExports.health = {
  // The LAN listener (--lan) behind the Setup page interface. After the first
  // pairing GET / answers 404, which still means it is up.
  "setup-page"(effects, duration) {
    return checkWebUrl("http://openbazaar.embassy:8790/")(effects, duration)
      .catch(catchError(effects));
  },
};
