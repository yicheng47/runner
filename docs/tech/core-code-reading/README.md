# Core code reading

Follow one mission message through `runnerd`. The log records what happened, the bus derives each slot's unread messages, the router decides when to send an inbox notice, and the session manager writes it to the terminal.

## Reading log

- [2026-12-23 · EventBus](./event-bus.md) — who owns the consumer thread, how a slot's inbox changes during replay, and where `runner msg read` resumes.

## Where to pick up

Start at [`RouterSubscriber`](../../../crates/runner-daemon/src/router/mod.rs#L923). Follow `appended()` and `caught_up()` separately. If a message and its acknowledgment arrive in the same batch, which callback lets the router decide whether a notice is still due?

For the full path through the terminal, see [Mission message delivery](../mission-message-delivery.md). For the wider process model, see [Sessions and routing](../sessions-and-routing.md).
