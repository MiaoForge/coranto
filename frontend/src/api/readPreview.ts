// A preview ends with a newline. The final snapshot must be present even
// when a peer closes immediately after sending the first frame.
export async function readPreview<T>(
  body: ReadableStream<Uint8Array>,
  decode: (value: unknown) => T,
  preview: (value: T) => void,
): Promise<T> {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let text = "";
  let delivered = false;
  try {
    for (;;) {
      const { value, done } = await reader.read();
      text += decoder.decode(value, { stream: !done });
      const end = text.indexOf("\n");
      if (end >= 0 && !delivered) {
        preview(decode(JSON.parse(text.slice(0, end))));
        delivered = true;
        text = text.slice(end + 1);
      }
      if (done) return decode(JSON.parse(text));
    }
  } finally {
    reader.releaseLock();
  }
}
