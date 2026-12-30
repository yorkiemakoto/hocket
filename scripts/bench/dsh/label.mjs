// DSH may cancel the stream at message_stop. Read the optional label as it
// arrives, without waiting for EOF or consuming the provider's original stream.
export async function modelLabel(response) {
  const reader = response.clone().body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  try {
    while (buffer.length < 65536) {
      const { value, done } = await reader.read();
      if (done) return null;
      buffer += decoder.decode(value, { stream: true });
      const lines = buffer.split("\n");
      buffer = lines.pop();
      for (const line of lines) {
        if (!line.startsWith("data:")) continue;
        const event = JSON.parse(line.slice(5));
        if (event.type !== "message_start") return null;
        const label = event.message?.model;
        return typeof label === "string" && /^[\w.-]{1,100}$/.test(label) ? label : null;
      }
    }
    return null;
  } finally {
    // Awaiting cancellation of one tee branch can block on the other reader.
    void reader.cancel().catch(() => {});
  }
}
