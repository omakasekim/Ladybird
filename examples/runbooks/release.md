# Release checklist

Run it with `lb runbook examples/runbooks/release.md`, or look first with `--dry-run`.
Every step runs in the `runbook-release` pane, one at a time; the run stops at the first failure.
Fix the problem, then continue with `lb runbook examples/runbooks/release.md --resume`.

## Clean tree

The release is cut from a clean, up-to-date main branch.

```sh {name=clean-tree}
test -z "$(git status --porcelain)" || { git status --short; exit 1; }
test "$(git rev-parse --abbrev-ref HEAD)" = main
```

## Format and lint

```console {name=lint}
$ cargo fmt --all -- --check
$ cargo clippy --workspace --all-targets -- -D warnings
```

## Tests

```sh {name=tests timeout=45m env=LADYBIRD_NO_OSASCRIPT=1}
cargo test --workspace
```

## Changelog

The changelog must have a section for the new version.

```sh {name=changelog}
grep -q "^## {{version}}" CHANGELOG.md
```

## Version bump

```bash {name=bump}
sed -i.bak 's/^version = ".*"/version = "{{version}}"/' Cargo.toml && rm Cargo.toml.bak
cargo update --workspace --offline
git commit -am "Release {{version}}"
```

## Tag

Tagging is the point of no return, so this step asks first.

```sh {name=tag confirm}
git tag -a "v{{version}}" -m "v{{version}}"
```

## Push

```sh {name=push confirm}
git push origin main "v{{version}}"
```

## Example output (not a step)

A `console` block with no `$ ` lines is output only, and `text` blocks never run:

```console
test result: ok. 512 passed; 0 failed
```
