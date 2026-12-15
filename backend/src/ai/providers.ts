const MAX_LINK_SNAPSHOT_BYTES = 2 * 1024 * 1024;
const LINK_FETCH_TIMEOUT_MS = 10_000;

export interface AiProviders {
  fetchLinkSnapshot(url: string): Promise<{ html: string; finalUrl: string; contentType: string | null }>;
  transcribeAudio(bytes: ArrayBuffer, mimeType: string): Promise<string>;
  describeImage(bytes: ArrayBuffer, mimeType: string): Promise<string>;
  embedTexts(texts: string[]): Promise<number[][]>;
  upsertVectors(vectors: VectorizeVector[]): Promise<void>;
  deleteVectors(ids: string[]): Promise<void>;
  queryVectors(vector: number[], options?: VectorizeQueryOptions): Promise<VectorizeMatches>;
}

function arrayBufferToBase64(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  const chunkSize = 0x8000;
  const chunks: string[] = [];
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const slice = bytes.subarray(i, i + chunkSize);
    chunks.push(String.fromCharCode(...slice));
  }
  return btoa(chunks.join(""));
}

async function readResponseWithLimit(response: Response, maxBytes: number): Promise<string> {
  if (!response.body) {
    const text = await response.text();
    if (new TextEncoder().encode(text).byteLength > maxBytes) {
      throw new Error("Link snapshot exceeded size limit");
    }
    return text;
  }

  const reader = response.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) {
        break;
      }
      if (value) {
        total += value.byteLength;
        if (total > maxBytes) {
          throw new Error("Link snapshot exceeded size limit");
        }
        chunks.push(value);
      }
    }
  } finally {
    reader.releaseLock();
  }

  const merged = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    merged.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return new TextDecoder().decode(merged);
}

export function createCloudflareAiProviders(
  env: Cloudflare.Env,
  overrides?: Partial<AiProviders>,
): AiProviders {
  const base: AiProviders = {
    async fetchLinkSnapshot(rawUrl: string) {
      let parsedUrl: URL;
      try {
        parsedUrl = new URL(rawUrl);
      } catch {
        throw new Error("Invalid link URL");
      }
      if (parsedUrl.protocol !== "http:" && parsedUrl.protocol !== "https:") {
        throw new Error(`Unsupported URL protocol: ${parsedUrl.protocol}`);
      }

      const response = await fetch(parsedUrl.toString(), {
        method: "GET",
        redirect: "follow",
        signal: AbortSignal.timeout(LINK_FETCH_TIMEOUT_MS),
        headers: {
          "User-Agent": "TypicaBot/1.0 (+https://typica.app)",
          Accept: "text/html,application/xhtml+xml,text/plain;q=0.9,*/*;q=0.5",
        },
      });
      if (!response.ok) {
        throw new Error(`Link fetch failed with status ${response.status}`);
      }
      const html = await readResponseWithLimit(response, MAX_LINK_SNAPSHOT_BYTES);
      return {
        html,
        finalUrl: response.url || parsedUrl.toString(),
        contentType: response.headers.get("Content-Type"),
      };
    },

    async transcribeAudio(bytes: ArrayBuffer, _mimeType: string) {
      if (!env.AI) {
        throw new Error("AI binding is unavailable");
      }
      const result = await env.AI.run("@cf/openai/whisper-large-v3-turbo", {
        audio: arrayBufferToBase64(bytes),
      });
      const text = typeof result?.text === "string" ? result.text.trim() : "";
      if (text.length > 0) {
        return text;
      }
      if (Array.isArray(result?.segments)) {
        return result.segments
          .map((seg) => (typeof seg.text === "string" ? seg.text.trim() : ""))
          .filter((part) => part.length > 0)
          .join(" ");
      }
      return "";
    },

    async describeImage(bytes: ArrayBuffer, mimeType: string) {
      if (!env.AI) {
        throw new Error("AI binding is unavailable");
      }
      const safeMime = mimeType && mimeType.startsWith("image/") ? mimeType : "image/png";
      const dataUri = `data:${safeMime};base64,${arrayBufferToBase64(bytes)}`;
      const result = await env.AI.run("@cf/meta/llama-3.2-11b-vision-instruct", {
        messages: [
          {
            role: "user",
            content: [
              {
                type: "text",
                text: "Describe this image concisely and transcribe any visible text (OCR).",
              },
              {
                type: "image_url",
                image_url: { url: dataUri },
              },
            ],
          },
        ],
        max_tokens: 512,
      });
      return typeof result?.response === "string" ? result.response.trim() : "";
    },

    async embedTexts(texts: string[]) {
      if (texts.length === 0) {
        return [];
      }
      if (!env.AI) {
        throw new Error("AI binding is unavailable");
      }
      const result = await env.AI.run("@cf/baai/bge-m3", {
        text: texts,
        truncate_inputs: true,
      });
      if (result && "data" in result && Array.isArray(result.data)) {
        return result.data;
      }
      if (result && "response" in result && Array.isArray(result.response)) {
        const first = result.response[0];
        if (Array.isArray(first)) {
          return result.response as number[][];
        }
      }
      throw new Error("Unexpected embedding output from @cf/baai/bge-m3");
    },

    async upsertVectors(vectors: VectorizeVector[]) {
      if (vectors.length === 0) {
        return;
      }
      if (!env.VEC) {
        throw new Error("Vectorize binding is unavailable");
      }
      await env.VEC.upsert(vectors);
    },

    async deleteVectors(ids: string[]) {
      if (ids.length === 0 || !env.VEC) {
        return;
      }
      await env.VEC.deleteByIds(ids);
    },

    async queryVectors(vector: number[], options?: VectorizeQueryOptions) {
      if (!env.VEC) {
        throw new Error("Vectorize binding is unavailable");
      }
      return env.VEC.query(vector, options);
    },
  };

  return {
    ...base,
    ...overrides,
  };
}
