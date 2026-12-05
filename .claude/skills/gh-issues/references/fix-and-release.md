# Fix, merge and release

Do each stage only when the user asked for it. A request for a PR is not a
request to merge, and a request to merge is not a request to release.

## Fix

1. Read the issue and its comments. Its "Done means" list is the target.
2. Branch from an up-to-date `main`, one branch and one PR per issue.
3. **Target `main` with every PR.** Avoid stacked PRs: merging them in order
   once left two fixes in feature branches and their issues open. If one issue
   depends on another, merge the first before opening the second. If you must
   stack, confirm each base is `main` before it is merged.
4. Update `README.md` and the in-app help for user-visible changes.
5. All of these pass before a commit:

   ```bash
   cargo fmt --check
   cargo clippy --all-targets -- -D warnings
   cargo test
   cargo build --release
   ```

6. Stage files by name. Open the PR with `Closes #N` in the body, saying what
   changed, what was verified and what was not.
7. Wait for CI on Linux, macOS and Windows: `gh pr checks <PR> --watch`.

## Test without harm

- Tests use fakes and never call GitHub.
- Drive the real program in `tmux` with `ISSUES_BOARD_CONFIG` pointing at a
  temporary file, so the user's settings stay untouched.
- Test writes with a fake `gh` script named by `ISSUES_BOARD_GH`. Do not write
  labels, runners, runs or other state to a real repository without permission.
- Never call the runner token endpoints for testing.
- Answer no, or `Esc`, to the label setup question.
- Say plainly which paths ran only against a fake.

## Review and merge

Have the diff reviewed by a reader who did not write it, if the user asked for
a review. Then merge with a merge commit and check the result:

```bash
gh pr merge <PR> --merge
git checkout main && git pull --ff-only && cargo test
gh issue view <N> --json state
```

## Release

1. On `main`, set `version` in `Cargo.toml`; `cargo build` updates `Cargo.lock`.
   New features raise the minor number, fixes the patch number. Ask if unsure.
2. Run the four checks above.
3. Commit only those two files as `Release X.Y.Z: <summary>`, push, and wait
   for CI on `main` to pass.
4. Tag and push; the tag must match `Cargo.toml`:

   ```bash
   git tag vX.Y.Z && git push origin vX.Y.Z
   gh run list --workflow Release --branch vX.Y.Z
   gh run watch <run-id> --exit-status
   ```

5. Check the release: six archives and `SHA256SUMS`. Download one archive into
   an empty directory, verify its checksum and run `--version`.

## Stop cleanly

If work stops without a fix, comment on the issue what was learned and which
branch holds the work. If it waits on something, say on what.
