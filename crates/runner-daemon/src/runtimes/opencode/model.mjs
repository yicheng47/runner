import { Plugin } from "@opencode/plugin";

export async function setup(context) {
  const model = context.options.model;
  if (!model?.variant) return;
  // Runner launches a private server; sessions from before it started belong
  // to native history and must retain their existing selection.
  const createdAfter = Date.now() - process.uptime() * 1000;
  const handled = new Set();
  const pending = new Map();
  const registration = await context.session.hook("prompt", async ({ sessionID }) => {
    if (handled.has(sessionID)) return;
    let inflight = pending.get(sessionID);
    if (!inflight) {
      inflight = (async () => {
        const session = await context.session.get({ sessionID });
        // Preserve child sessions, pre-launch history, sessions that already
        // carry an explicit model/variant (e.g. TUI default or intentional
        // native override), and sessions with prior messages.
        if (session.parentID || session.time.created < createdAfter || session.model) {
          handled.add(sessionID);
          return;
        }
        const messages = await context.session.context({ sessionID });
        if (messages.length) {
          handled.add(sessionID);
          return;
        }
        // Admission precedes model resolution, including --prompt and /new.
        // Persist the requested variant once per fresh root session so later
        // native TUI choices and resume always win.
        await context.session.switchModel({ sessionID, model });
        handled.add(sessionID);
      })().finally(() => {
        pending.delete(sessionID);
      });
      pending.set(sessionID, inflight);
    }
    await inflight;
  });
  return () => registration.dispose();
}

export default Plugin.define({ id: "runner.opencode.status", setup });
