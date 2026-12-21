import { config } from "@/config";

export interface HttpRequestOptions {
  params?: Record<string, string | number | boolean | undefined>;
  headers?: Record<string, string>;
  signal?: AbortSignal;
}

export interface HttpResponse<T = unknown> {
  data: T;
  status: number;
}

export class HttpError extends Error {
  response: { status: number };

  constructor(status: number, message: string) {
    super(message);
    this.name = "HttpError";
    this.response = { status };
  }
}

function buildUrl(
  baseUrl: string,
  path: string,
  params?: Record<string, string | number | boolean | undefined>,
): string {
  const base = baseUrl.replace(/\/$/, "");
  const cleanPath = path.replace(/^\//, "");
  const url = /^https?:\/\//i.test(path) ? path : `${base}/${cleanPath}`;
  if (!params) return url;
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value !== undefined) search.set(key, String(value));
  }
  const qs = search.toString();
  if (!qs) return url;
  return url.includes("?") ? `${url}&${qs}` : `${url}?${qs}`;
}

export class HttpMaker {
  private async send<T>(
    method: string,
    url: string,
    body?: unknown,
    options?: HttpRequestOptions,
  ): Promise<HttpResponse<T>> {
    const target = buildUrl(config.api.urls.http, url, options?.params);
    const headers: Record<string, string> = {
      accept: "application/json",
      ...(options?.headers ?? {}),
    };
    const init: RequestInit = {
      method,
      credentials: "same-origin",
      cache: "no-store",
      headers,
      signal: options?.signal,
    };
    if (body !== undefined) {
      headers["content-type"] = "application/json; charset=utf-8";
      init.body = JSON.stringify(body);
    }
    const response = await fetch(target, init);
    if (!response.ok) {
      throw new HttpError(response.status, `HTTP ${response.status}`);
    }
    const data = (await response.json()) as T;
    return { data, status: response.status };
  }

  async get<T>(url: string, options?: HttpRequestOptions): Promise<HttpResponse<T>> {
    return this.send<T>("GET", url, undefined, options);
  }

  async post<T, R = T>(
    url: string,
    data?: T,
    options?: HttpRequestOptions,
  ): Promise<HttpResponse<R>> {
    return this.send<R>("POST", url, data, options);
  }

  async put<T, R = T>(
    url: string,
    data?: T,
    options?: HttpRequestOptions,
  ): Promise<HttpResponse<R>> {
    return this.send<R>("PUT", url, data, options);
  }

  async delete<T>(url: string, options?: HttpRequestOptions): Promise<HttpResponse<T>> {
    return this.send<T>("DELETE", url, undefined, options);
  }
}

export const http = new HttpMaker();
