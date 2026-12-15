# Contributing to AgentShelf

Thanks for helping. Bug reports, ideas and pull requests are all welcome.

## Before you start

- For anything bigger than a small fix, open an issue first so we can agree on the approach.
- Run the checks before you open a pull request:

  ```sh
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets --all-features -- -D warnings
  cargo test --workspace --all-features
  cd apps/desktop && npx tsc --noEmit
  ```

- Retrieval changes need evidence that they help in general, across different kinds of documents, not on one
  example. Say in the pull request how you checked.

## Contributor licence agreement

AgentShelf is licensed under the AGPL-3.0. So that the project can also be offered under other terms in the
future (for example, a commercial edition), contributions need a licence grant beyond the AGPL.

By submitting a pull request, you agree that:

1. You wrote the contribution, or have the right to submit it, and it isn't subject to terms that conflict
   with this agreement.
2. You license your contribution to the project maintainer (Tejas Ghutukade) under the AGPL-3.0, and also
   grant the maintainer a perpetual, worldwide, non-exclusive, royalty-free, irrevocable licence to use,
   modify, sublicense and distribute it under any other licence terms.
3. You keep the copyright in your contribution.

Add `I agree to the contributor licence agreement in CONTRIBUTING.md.` to your first pull request.
