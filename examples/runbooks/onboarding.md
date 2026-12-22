# Onboarding: a working dev setup

`lb runbook --step examples/runbooks/onboarding.md` asks before each step (Enter runs it,
`s` skips it, `q` stops). Steps that only check something are safe to rerun.

## Toolchain

```console {name=rust}
$ rustc --version
$ cargo --version
```

## Git identity

The values are asked for once and kept for `--resume` (secrets never are).

```sh {name=git-identity}
git config --global user.name >/dev/null || git config --global user.name "{{full_name}}"
git config --global user.email >/dev/null || git config --global user.email "{{email}}"
```

## Clone the workspace

```bash {name=clone cwd=~ timeout=10m}
mkdir -p src
cd src
[[ -d ladybird ]] || git clone "{{repo_url}}" ladybird
```

## First build

```sh {name=build cwd=~/src/ladybird timeout=30m}
cargo build --workspace
```

## Registry token

The token is typed masked (its name contains `token`) and is not saved anywhere by Ladybird.
The step script holding it deletes itself before it runs.

```sh {name=registry-login cwd=~/src/ladybird confirm}
printf '%s\n' "{{registry_token}}" | cargo login
```

## Smoke test

```sh {name=smoke cwd=~/src/ladybird}
./target/debug/lb --version
```
