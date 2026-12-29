import type {
  FrontendLogEventRequest,
  LogEntryDto,
  LogLevel,
} from "../generated";

export const MAX_FRONTEND_LOG_BUFFER = 300;
const MAX_MESSAGE_CHARS = 4096;
const MAX_COMPONENT_CHARS = 128;
const MAX_FIELDS_COUNT = 24;
const MAX_FIELD_KEY_CHARS = 64;
const MAX_FIELD_VALUE_CHARS = 1024;
const REDACTED = "[REDACTED]";

const SENSITIVE_KEY_SUBSTRINGS: ReadonlyArray<string> = [
  "token",
  "secret",
  "password",
  "passwd",
  "passphrase",
  "authorization",
  "cookie",
  "csrf",
  "api_key",
  "apikey",
  "body_text",
  "raw_diff",
  "raw_email",
  "smtp",
  "private_key",
  "credential",
  "ssh_auth_sock",
  "gpg_agent_info",
  "session_id",
];

const PEM_PRIVATE_KEY_RE =
  /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)/g;
const INLINE_HEADER_RE =
  /\b(proxy-authorization|authorization|x-coranto-csrf|x-api-key|x-auth-token|set-cookie|cookie):[ \t]*[^\r\n"']+/gi;
const TOKEN_PREFIX_RE =
  /(^|[^A-Za-z0-9_])(ghp_|gho_|ghu_|ghs_|ghr_|github_pat_|sk-)[^\s,;)"'\]]+/g;
const AUTH_SCHEME_RE =
  /(^|[^A-Za-z0-9_])(bearer|basic|token)([ \t]+)[^\s,;)"'\]]+/gi;
const INLINE_KV_RE =
  /(^|[^A-Za-z0-9_-])(GH_TOKEN|GITHUB_TOKEN|SMTP_PASSWORD|SMTP_PASS|API_KEY|AUTH_TOKEN|APPROVAL_TOKEN|CLIENT_SECRET|SECRET_KEY|PASSPHRASE|GPG_PASSPHRASE|X_CORANTO_CSRF|CSRF_TOKEN|PASSWORD|TOKEN|SECRET)=("[^"]*"|'[^']*'|[^\s,;)&|]+)/gi;
const URL_USERINFO_RE = /\b([a-zA-Z][a-zA-Z0-9+.-]*:\/\/)([^/\s@]+)@/g;

export type LogForwarder = (payload: FrontendLogEventRequest) => Promise<unknown>;

/** Returns true when a structured log field key must be unconditionally redacted. */
export function isSensitiveLogKey(key: string): boolean {
  const normalized = key.toLowerCase().replace(/-/g, "_");
  return SENSITIVE_KEY_SUBSTRINGS.some((needle) => normalized.includes(needle));
}

/** Scrubs inline tokens, credentials, auth headers, private keys, and URL userinfo. */
export function redactLogText(input: string): string {
  let out = input.replace(PEM_PRIVATE_KEY_RE, REDACTED);
  out = out.replace(INLINE_HEADER_RE, (_m, header: string) => `${header}: ${REDACTED}`);
  out = out.replace(
    TOKEN_PREFIX_RE,
    (_m, lead: string, prefix: string) => `${lead}${prefix}${REDACTED}`,
  );
  out = out.replace(
    AUTH_SCHEME_RE,
    (_m, lead: string, scheme: string, ws: string) => `${lead}${scheme}${ws}${REDACTED}`,
  );
  out = out.replace(
    INLINE_KV_RE,
    (_m, lead: string, key: string, rawVal: string) => {
      if (rawVal.startsWith('"') && rawVal.endsWith('"')) {
        return `${lead}${key}="${REDACTED}"`;
      }
      if (rawVal.startsWith("'") && rawVal.endsWith("'")) {
        return `${lead}${key}='${REDACTED}'`;
      }
      return `${lead}${key}=${REDACTED}`;
    },
  );
  out = out.replace(
    URL_USERINFO_RE,
    (_m, scheme: string) => `${scheme}${REDACTED}@`,
  );
  return out;
}

function truncate(value: string, maxLen: number): string {
  return value.length > maxLen ? value.slice(0, maxLen) : value;
}

function stringifyFieldValue(value: unknown): string {
  if (typeof value === "string") {
    return value;
  }
  if (
    typeof value === "number" ||
    typeof value === "boolean" ||
    typeof value === "bigint"
  ) {
    return String(value);
  }
  if (value instanceof Error) {
    return value.message || value.name;
  }
  try {
    return JSON.stringify(value) ?? String(value);
  } catch {
    return "[unserializable]";
  }
}

/** Converts arbitrary field values into bounded, redacted string pairs. */
export function redactLogFields(
  fields?: Readonly<Record<string, unknown>>,
): Record<string, string> | undefined {
  if (!fields) {
    return undefined;
  }
  const out: Record<string, string> = {};
  let count = 0;
  for (const [rawKey, rawValue] of Object.entries(fields)) {
    if (count >= MAX_FIELDS_COUNT) {
      break;
    }
    const key = truncate(rawKey.trim(), MAX_FIELD_KEY_CHARS);
    if (!key || rawValue === undefined || rawValue === null) {
      continue;
    }
    out[key] = isSensitiveLogKey(key)
      ? REDACTED
      : truncate(redactLogText(stringifyFieldValue(rawValue)), MAX_FIELD_VALUE_CHARS);
    count += 1;
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

const buffer: LogEntryDto[] = [];
let forwarder: LogForwarder | null = null;
let forwardingInFlight = false;
let globalListenersInstalled = false;

/** Registers (or clears) the backend forwarding transport for warn/error events. */
export function setLogForwarder(fn: LogForwarder | null): void {
  forwarder = fn;
}

/** Returns a snapshot of the bounded client-side log ring buffer (newest-first). */
export function getBufferedLogs(): ReadonlyArray<LogEntryDto> {
  return [...buffer].reverse();
}

/** Clears the client-side log ring buffer (primarily for deterministic tests). */
export function clearBufferedLogs(): void {
  buffer.length = 0;
}

function recordEntry(
  level: LogLevel,
  rawComponent: string,
  rawMessage: string,
  rawFields?: Readonly<Record<string, unknown>>,
): LogEntryDto {
  const component =
    truncate(redactLogText(rawComponent.trim()), MAX_COMPONENT_CHARS) || "frontend";
  const message =
    truncate(redactLogText(rawMessage.trim()), MAX_MESSAGE_CHARS) || "(empty)";
  const fields = redactLogFields(rawFields);

  const entry: LogEntryDto = {
    timestamp_unix_ms: Date.now(),
    level,
    source: "frontend",
    component,
    message,
    ...(fields ? { fields } : {}),
  };

  if (buffer.length >= MAX_FRONTEND_LOG_BUFFER) {
    buffer.shift();
  }
  buffer.push(entry);

  // Non-reentrant forwarding: never forward while another log POST is active,
  // and silently swallow failures so a broken log endpoint can never loop.
  if (
    (level === "warn" || level === "error") &&
    forwarder !== null &&
    !forwardingInFlight &&
    component !== "log-forwarder"
  ) {
    const activeForwarder = forwarder;
    forwardingInFlight = true;
    const payload: FrontendLogEventRequest = {
      level: entry.level,
      component: entry.component,
      message: entry.message,
      ...(entry.fields ? { fields: entry.fields } : {}),
    };
    void Promise.resolve()
      .then(() => activeForwarder(payload))
      .catch(() => {
        // Intentionally swallow forwarding errors to prevent recursive log storms.
      })
      .finally(() => {
        forwardingInFlight = false;
      });
  }

  return entry;
}

/** Structured, redacted frontend logger with bounded memory buffer & remote error forwarding. */
export const logger = {
  debug(
    component: string,
    message: string,
    fields?: Readonly<Record<string, unknown>>,
  ): LogEntryDto {
    return recordEntry("debug", component, message, fields);
  },
  info(
    component: string,
    message: string,
    fields?: Readonly<Record<string, unknown>>,
  ): LogEntryDto {
    return recordEntry("info", component, message, fields);
  },
  warn(
    component: string,
    message: string,
    fields?: Readonly<Record<string, unknown>>,
  ): LogEntryDto {
    return recordEntry("warn", component, message, fields);
  },
  error(
    component: string,
    message: string,
    fields?: Readonly<Record<string, unknown>>,
  ): LogEntryDto {
    return recordEntry("error", component, message, fields);
  },
};

function formatUnknownError(reason: unknown): {
  message: string;
  fields?: Record<string, unknown>;
} {
  if (reason instanceof Error) {
    return {
      message: reason.message || reason.name,
      fields: {
        error_name: reason.name,
        ...(reason.stack ? { stack: reason.stack.slice(0, 512) } : {}),
      },
    };
  }
  return {
    message: stringifyFieldValue(reason),
  };
}

/**
 * Installs global `window` error and `unhandledrejection` handlers once,
 * returning an idempotent teardown callback for React unmount cleanup.
 */
export function installGlobalErrorListeners(): () => void {
  if (typeof window === "undefined" || globalListenersInstalled) {
    return () => {};
  }
  globalListenersInstalled = true;

  const onError = (event: ErrorEvent) => {
    const message = event.message || (event.error instanceof Error ? event.error.message : "Unhandled window error");
    logger.error("window", message, {
      ...(event.filename ? { filename: event.filename } : {}),
      ...(event.lineno > 0 ? { lineno: event.lineno } : {}),
      ...(event.colno > 0 ? { colno: event.colno } : {}),
    });
  };

  const onUnhandledRejection = (event: PromiseRejectionEvent) => {
    const { message, fields } = formatUnknownError(event.reason);
    logger.error("promise", message || "Unhandled promise rejection", fields);
  };

  window.addEventListener("error", onError);
  window.addEventListener("unhandledrejection", onUnhandledRejection);

  return () => {
    window.removeEventListener("error", onError);
    window.removeEventListener("unhandledrejection", onUnhandledRejection);
    globalListenersInstalled = false;
  };
}
