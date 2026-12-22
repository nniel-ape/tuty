import { execFile, spawn } from "node:child_process";
import { promisify } from "node:util";

export default function (pi) {
  const tuty = process.env.TUTY_BIN!;
  const peer = process.env.TUTY_PEER;
  const run = promisify(execFile);
  const controller = new AbortController();
  const options = { signal: controller.signal, maxBuffer: 8 * 1024 * 1024 };
  pi.registerTool({
    name: "tuty_send", label: "Send mail", description: "Send text to the peer agent",
    parameters: { type: "object", properties: { text: { type: "string" } }, required: ["text"] },
    async execute(_id, { text }) {
      await new Promise<void>((resolve, reject) => {
        const child = spawn(tuty, ["msg", "send", ...(peer ? ["--to", peer] : ["--peer"]), "--stdin"],
                            { signal: controller.signal, stdio: ["pipe", "ignore", "pipe"] });
        child.on("error", reject);
        child.stdin.on("error", reject);
        child.stderr.resume();
        child.on("close", code => code === 0 ? resolve() : reject(new Error("Tuty mail failed")));
        child.stdin.end(text);
      });
      return { content: [{ type: "text", text: "Queued" }], details: {} };
    }
  });
  pi.on("session_shutdown", () => controller.abort());
  pi.on("session_start", (event, ctx) => {
    if (event.reason !== "startup") return;
    async function listen() {
      while (!controller.signal.aborted) {
        const { stdout } = await run(tuty, ["--json", "msg", "read", "--wait"], options);
        const msg = JSON.parse(stdout).messages[0];
        const label = peer && msg.from === peer ? "Peer" : "Tuty sender " + msg.from;
        await pi.sendUserMessage(label + ": " + msg.body, { deliverAs: "followUp" });
        await run(tuty, ["msg", "ack", msg.id], options);
      }
    }
    listen().catch(error => {
      if (!controller.signal.aborted) ctx.ui.notify("Tuty mail stopped: " + error.message, "error");
    });
  });
}
