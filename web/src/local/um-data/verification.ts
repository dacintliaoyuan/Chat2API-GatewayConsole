/** Select actual UM verification evidence independently of operation completion. */
import { count, nonnegative, object, text } from "../../console/backend/normalize";
import type { JsonObject, UmOperationPayload } from "../../console/backend/types";
import type { Load, UmLogin, UmVerify } from "../um-ui/contract";
import { loaded } from "../um-ui/format";

function verificationAt(row: JsonObject | null): number | null {
  const checked = nonnegative(row?.checked_epoch);
  return checked !== null && checked > 0 && checked <= 8.64e12 ? Math.round(checked * 1000) : null;
}

function verificationResult(verdict: string | null, detail: string, at: number): UmVerify {
  switch (verdict) {
    case "valid": return { result: "passed", word: "通过", detail, at };
    case "rejected": return { result: "failed", word: "凭据被拒", detail, at };
    case "needs_login": return { result: "failed", word: "需要登录", detail, at };
    case "unknown": return { result: "unknown", word: "暂时无法核验", detail, at };
    default: return null;
  }
}

export function verifyFrom(operations: UmOperationPayload[], at: number): Load<UmVerify> {
  let latest: UmVerify = null;
  for (const operation of operations) {
    if (operation.action !== "account.um_verify" || operation.state !== "succeeded") continue;
    const result = operation.result;
    const note = text(result?.note);
    // Older consoles substituted a local time for replies without a clock.
    if (note?.includes("端点未带时间")) continue;
    const stamp = verificationAt(result);
    if (stamp === null || (latest !== null && stamp <= latest.at)) continue;
    const detail = text(result?.reason) ?? note ?? "手动核验";
    const candidate = verificationResult(text(result?.verify), detail, stamp);
    if (candidate) latest = candidate;
  }
  return { state: "ready", data: latest, at };
}

export function latestVerification(login: Load<UmLogin>, manual: Load<UmVerify>): Load<UmVerify> {
  const loadedLogin = loaded(login);
  const recorded = loadedLogin?.data.verification;
  if (!loadedLogin || !recorded || recorded.at <= (loaded(manual)?.data?.at ?? 0)) return manual;
  return loadedLogin.stale
    ? { state: "stale", data: recorded, at: recorded.at, failure: loadedLogin.stale }
    : { state: "ready", data: recorded, at: recorded.at, refreshing: loadedLogin.refreshing };
}

export function recordedVerification(value: unknown): UmVerify {
  const evidence = object(value);
  const source = text(evidence?.source);
  const at = verificationAt(evidence);
  if ((source !== "auth_watch" && source !== "login") || at === null) return null;
  const status = count(evidence?.upstream_status);
  const detail = [
    source === "auth_watch" ? "后台巡检" : "登录后核验",
    status === null ? null : `HTTP ${status}`,
  ].filter(Boolean).join(" · ");
  return verificationResult(text(evidence?.verdict), detail, at);
}
