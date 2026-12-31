// Sends prompts to the language model that the user chose, with the user's own key: Anthropic's
// Messages API, or the chat completions that OpenAI and most local servers (Ollama, LM Studio,
// llama.cpp, vLLM) speak. Nothing here stores the key, and no error text contains it.

import { isLoopbackHost, isTauriRuntime, parseEndpointUrl } from "@sparq/client";

export type ServiceKind = "anthropic" | "openai" | "other";

export interface ModelService {
  kind: ServiceKind;
  /** The base address of an `"other"` service, such as `http://localhost:11434/v1`. */
  address: string;
  key: string;
  model: string;
}

const FIXED_ADDRESS = {
  anthropic: "https://api.anthropic.com/v1",
  openai: "https://api.openai.com/v1",
};

/** Room for the model's reasoning as well as the query. Anthropic requires a number. */
const MAX_TOKENS = 16_000;

/** Long enough for the reason of a refusal, short enough for one line of the bar. */
const MAX_DETAIL = 300;

function baseAddress(service: ModelService): string {
  return service.kind === "other" ? service.address : FIXED_ADDRESS[service.kind];
}

/** The host that gets the prompts, or null while there is no usable address. */
export function modelHost(service: ModelService): string | null {
  return parseEndpointUrl(baseAddress(service))?.host ?? null;
}

/** Why nothing can be sent to this service yet, or null. */
export function serviceProblem(service: ModelService): string | null {
  const url = parseEndpointUrl(baseAddress(service));
  if (!url) return "Enter the address of the model service.";
  if (url.username || url.password) return "Put the key in the key field, not in the address.";
  if (service.kind !== "other" && !service.key.trim()) return "Enter your key.";
  if (url.protocol === "http:" && !isLoopbackHost(url.hostname)) {
    if (service.key.trim()) return "A key needs an https:// address.";
    if (typeof window !== "undefined" && window.location.protocol === "https:") {
      return "This page can only reach https:// addresses and servers on this computer.";
    }
  }
  return null;
}

/** True when the prompts travel unencrypted over a network. */
export function isPlaintext(service: ModelService): boolean {
  const url = parseEndpointUrl(baseAddress(service));
  return url?.protocol === "http:" && !isLoopbackHost(url.hostname);
}

/** The names of the models that the service offers this key. */
export async function listModels(service: ModelService, signal?: AbortSignal): Promise<string[]> {
  const page = service.kind === "anthropic" ? "/models?limit=1000" : "/models";
  const { data } = (await request(service, page, { signal })) as { data?: { id?: unknown }[] };
  const names = Array.isArray(data) ? data.map((m) => m?.id) : [];
  return names.filter((id): id is string => typeof id === "string");
}

/** The model's reply to `prompt`. */
export async function complete(
  service: ModelService,
  prompt: string,
  signal?: AbortSignal,
): Promise<string> {
  const { model, kind } = service;
  const messages = [{ role: "user", content: prompt }];
  const [path, body] =
    kind === "anthropic"
      ? ["/messages", { model, max_tokens: MAX_TOKENS, messages }]
      : ["/chat/completions", { model, messages }];
  const answer = await request(service, path, {
    method: "POST",
    body: JSON.stringify(body),
    signal,
  });
  return kind === "anthropic" ? messageText(answer) : completionText(answer);
}

const DECLINED = "The model declined to answer.";
const CUT_OFF = "The reply was cut off before its end.";
const EMPTY = "The model's reply is empty.";

function messageText(answer: unknown): string {
  const { content, stop_reason } = (answer ?? {}) as {
    content?: { type?: string; text?: string }[];
    stop_reason?: string;
  };
  if (stop_reason === "refusal") throw new Error(DECLINED);
  if (stop_reason === "max_tokens") throw new Error(CUT_OFF);
  const blocks = Array.isArray(content) ? content : [];
  const text = blocks.map((b) => (b.type === "text" ? (b.text ?? "") : "")).join("");
  if (!text.trim()) throw new Error(EMPTY);
  return text;
}

function completionText(answer: unknown): string {
  const { choices } = (answer ?? {}) as {
    choices?: {
      message?: { content?: unknown; refusal?: unknown };
      finish_reason?: string;
    }[];
  };
  const choice = Array.isArray(choices) ? choices[0] : undefined;
  if (choice?.message?.refusal || choice?.finish_reason === "content_filter") {
    throw new Error(DECLINED);
  }
  if (choice?.finish_reason === "length") throw new Error(CUT_OFF);
  const text = choice?.message?.content;
  if (typeof text !== "string" || !text.trim()) throw new Error(EMPTY);
  return text;
}

async function request(
  service: ModelService,
  path: string,
  init: RequestInit,
): Promise<unknown> {
  const problem = serviceProblem(service);
  if (problem) throw new Error(problem);
  const host = modelHost(service);
  let response: Response;
  let text: string;
  try {
    response = await fetch(baseAddress(service).trim().replace(/\/+$/, "") + path, {
      ...init,
      headers: headers(service, init.body !== undefined),
      // The key goes to the address the user chose and nowhere else.
      redirect: "error",
      credentials: "omit",
      referrerPolicy: "no-referrer",
      cache: "no-store",
    });
    text = await response.text();
  } catch (e) {
    if (init.signal?.aborted) throw e;
    throw new Error(isTauriRuntime() && e instanceof Error ? e.message : unreachable(service));
  }
  const answer = parseJson(text);
  if (response.ok) {
    if (answer === undefined) throw new Error(`${host} did not answer with JSON.`);
    return answer;
  }
  const said = errorDetail(answer, service.key.trim());
  const what = response.status === 401 ? "refused the key" : `answered ${response.status}`;
  throw new Error(`${host} ${what}${said ? `: ${said}` : "."}`);
}

function headers(service: ModelService, json: boolean): Record<string, string> {
  const key = service.key.trim();
  const type: Record<string, string> = json ? { "content-type": "application/json" } : {};
  if (service.kind === "anthropic") {
    return {
      ...type,
      "x-api-key": key,
      "anthropic-version": "2023-06-01",
      // Without it the service refuses requests from a web page.
      "anthropic-dangerous-direct-browser-access": "true",
    };
  }
  return key ? { ...type, authorization: `Bearer ${key}` } : type;
}

/** A browser hides why a request failed, so this names the usual causes. The desktop app knows. */
function unreachable(service: ModelService): string {
  const url = parseEndpointUrl(baseAddress(service));
  if (!url || !isLoopbackHost(url.hostname)) {
    return `No answer from ${url?.host}. Check the address, and that the service allows requests from web pages (CORS).`;
  }
  const origin = typeof window === "undefined" ? "" : window.location.origin;
  return `No answer from ${url.host}. Check that the server runs and allows requests from this page. For Ollama, set OLLAMA_ORIGINS=${origin} before you start it.`;
}

function parseJson(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}

/** What the service says went wrong, on one line and without the key. */
function errorDetail(answer: unknown, key: string): string {
  const error = (answer as { error?: unknown } | null | undefined)?.error;
  const said = typeof error === "string" ? error : (error as { message?: unknown } | null)?.message;
  if (typeof said !== "string") return "";
  const line = (key ? said.replaceAll(key, "…") : said).replace(/\s+/g, " ").trim();
  return line.length > MAX_DETAIL ? `${line.slice(0, MAX_DETAIL)}…` : line;
}
