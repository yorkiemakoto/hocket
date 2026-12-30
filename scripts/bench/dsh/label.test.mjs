import assert from "node:assert/strict";
import { test } from "node:test";
import { modelLabel } from "./label.mjs";

test("capture a split label before EOF without stealing the provider's bytes", async () => {
  const parts = [
    'event: message_start\r\ndata: {"type":"message_',
    'start","message":{"model":"deepseek-flash"}}\r\n\r\n',
  ];
  let source;
  const response = new Response(
    new ReadableStream({
      start(controller) {
        source = controller;
      },
    }),
  );
  const label = modelLabel(response);
  for (const part of parts) source.enqueue(new TextEncoder().encode(part));
  assert.equal(await label, "deepseek-flash");
  source.close();
  assert.equal(await response.text(), parts.join(""));
});

test("no label on a stream without model metadata", async () => {
  const response = new Response('data: {"type":"message_start","message":{}}\n');
  assert.equal(await modelLabel(response), null);
  await response.body.cancel();
});
