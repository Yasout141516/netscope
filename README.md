# NetScope

A Windows desktop app (Rust + Tauri) that answers "my internet is bad, so whose fault is it?"

NetScope tests each layer in turn: this PC, Wi-Fi, router, DNS, ISP and internet. It names the layer that failed, keeps the evidence, and turns logged outages into a report you can send to your provider. It runs without admin rights and sends nothing to the cloud.

**Status:** the design has been reviewed. No code yet.

- Design: [docs/superpowers/specs/2026-12-13-netscope-v1-design.md](docs/superpowers/specs/2026-12-13-netscope-v1-design.md)
