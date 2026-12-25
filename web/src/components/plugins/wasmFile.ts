// What a plugin file says about itself, read in the browser before upload.

/** Written into every plugin by the plugin SDK. */
const METADATA_SECTION = 'cc_lb.plugin.v2';
const MAGIC = [0x00, 0x61, 0x73, 0x6d];
const HEADER_BYTES = 8;
const CUSTOM_SECTION = 0;

export interface WasmFileInfo {
  /** Undefined when the file carries no plugin metadata; the server says why. */
  name?: string;
  version?: string;
}

function text(value: unknown): string | undefined {
  return typeof value === 'string' && value ? value : undefined;
}

/** Null when the bytes are no WebAssembly module at all. */
export function readWasmFile(bytes: Uint8Array): WasmFileInfo | null {
  if (
    bytes.length < HEADER_BYTES ||
    MAGIC.some((byte, index) => bytes[index] !== byte)
  ) {
    return null;
  }
  let at = HEADER_BYTES;
  /** An unsigned LEB128 number; NaN when the file ends inside it. */
  const size = () => {
    let value = 0;
    for (let scale = 1; ; scale *= 128) {
      const byte = bytes[at];
      if (byte === undefined) return Number.NaN;
      at += 1;
      value += (byte & 0x7f) * scale;
      if (byte < 0x80) return value;
    }
  };
  const decoder = new TextDecoder();
  while (at < bytes.length) {
    const id = bytes[at];
    at += 1;
    const length = size();
    const end = at + length;
    if (!(end <= bytes.length)) return {};
    if (id === CUSTOM_SECTION) {
      const nameLength = size();
      const name = decoder.decode(bytes.subarray(at, at + nameLength));
      if (name === METADATA_SECTION) {
        try {
          const metadata: unknown = JSON.parse(
            decoder.decode(bytes.subarray(at + nameLength, end)),
          );
          if (!metadata || typeof metadata !== 'object') return {};
          const { name, version } = metadata as Record<string, unknown>;
          return { name: text(name), version: text(version) };
        } catch {
          return {};
        }
      }
    }
    at = end;
  }
  return {};
}
