---
status: living
---

# Roadmap

Sunrise has no v1. The product version stays at v0.x
([ADR-0042](./11-adr/0042-v0-forever.md)), and nothing is "deferred past" a
release. Work is **ranked**, and the
[Sunrise App project board](https://github.com/users/justin13888/projects/1)
holds the order and the live state: a **Phase** field (P0–P6) and a **Rank**
number on every open issue. This file holds only the rules the board follows.

## The invariant everything is ranked against

> Merging vaults across client versions MUST NEVER break and MUST NEVER lose data.

A phase that ships features on top of a merge model that loses data only adds
more data to lose. So the phases run in a fixed order: integrity (P0), then the
commit tree and schema machinery that makes the invariant true (P1), then the
domain model the UX needs (P2), then macOS completed on that model (P3), then
the phone (P5), then more platforms (P6). Server production work (P4) runs
alongside P2 and P3, because it shares no code with them.

## Triage rules

- **Every open issue has exactly one Phase and one Rank.** An issue without them
  is untriaged and is ranked before anything else is picked up.
- **Rank is one total order across the board.** A lower rank number is done
  first, and phases are contiguous runs of it. The rank is a sort order, not an
  estimate.
- **An issue moves phase only by editing its board fields**, with the reason in
  a comment. It never moves by relabelling it "later".
- **An issue closes only when every client it names can reach the feature**, or an
  open issue it links covers the rest. A model, a command or a binding nobody can
  use from an app is not done.
- **A bug that breaks the invariant goes to P0**, whatever it touches.
- **Dependencies override rank.** Where an issue says "Depends on", the
  dependency is done first, even if it is ranked later.
