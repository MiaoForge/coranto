use coranto_guardrail::*;
use std::{fs, path::PathBuf};
use tempfile::TempDir;
fn setup_worktree() -> (TempDir, PathBuf, PathBuf) {
    let root = TempDir::new().expect("tempdir");
    let wt = root.path().join("wt-item-22");
    let outside = root.path().join("outside");
    let sibling = root.path().join("wt-item-220");
    fs::create_dir_all(wt.join("src")).expect("create wt/src");
    fs::create_dir_all(&outside).expect("create outside");
    fs::create_dir_all(&sibling).expect("create sibling");
    fs::write(wt.join("src/lib.rs"), "pub fn ok() {}\n").expect("write lib.rs");
    fs::write(outside.join("secret.txt"), "top-secret").expect("write secret");
    fs::write(sibling.join("other.txt"), "other-worktree").expect("write sibling");
    (root, wt, outside)
}

#[test]
fn gate1_requires_exact_git_and_build_options() {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    // Exercise the policy only. No command or helper is launched.
    for (command, allowed) in [
        ("git grep --open-files-in-page='git push' needle", false),
        ("git grep --open-files-in-pager=less needle", false),
        ("git diff --ext-dif", false),
        ("git diff --textcon", false),
        ("git diff --out=.git", false),
        ("git format-patch --output-direc=out HEAD", false),
        ("git grep --no-inde needle", false),
        ("git commit --gpg-s", false),
        ("git commit --signo", false),
        ("git commit --trail", false),
        ("git commit --templa=msg", false),
        ("git-commit --reuse-m=HEAD", false),
        ("git-tag --sig v1", false),
        ("git add --pathspec-from-f=list", false),
        ("git config --fi=conf --list", false),
        ("git rebase --exe=cmd HEAD", false),
        ("git --config-e=a=b status", false),
        ("git --exec-pa=src status", false),
        ("git --git-di=src status", false),
        ("git --work-t=src status", false),
        ("git --namesp=topic status", false),
        ("git --pagin log", false),
        ("git --unknown status", false),
        ("git log --unknown=1", false),
        ("git status --output=result", false),
        ("git --no-pager status --short --branch", true),
        ("git -C src diff --cached --stat --no-ext-diff", true),
        ("git diff --output=patch.txt HEAD", true),
        ("git log --oneline --decorate --max-count=3", true),
        ("git show --format=short --no-patch HEAD", true),
        ("git grep --line-number --fixed-strings needle -- src", true),
        ("git config --get user.name", true),
        ("git commit --allow-empty --message=ok", true),
        ("git commit -m --literal", true),
        ("git diff -- --literal", true),
        ("git rev-parse --show-toplevel", true),
        ("git ls-files --cached", true),
        ("cargo build --worksp", false),
        ("cargo test --workspace -- --nocapture", true),
        ("make --eval=x", false),
        ("make --jobs=2", true),
        ("make -j4 all", true),
        ("make -f local.mk", false),
        ("gmake -Iinclude", false),
        ("make --include-dir=src", false),
        ("make -C src", false),
        ("make SHELL=sh", false),
        ("cargo build --config=local.toml", false),
        ("cargo build --manifest-path=Cargo.toml", false),
        ("cargo build --target-dir=out", false),
        ("cargo unknown", false),
        ("qemu-system-riscv64 -kernel ../outside/secret", false),
        ("qemu-system-arm -unknown", false),
        ("diff -u a b", true),
        ("diff -z a b", false),
        ("rg --unk needle", false),
        ("fd --unk needle", false),
    ] {
        let argv = if command.contains("'git push'") {
            vec!["git", "grep", "--open-files-in-page=git push", "needle"]
        } else {
            command.split_whitespace().collect()
        };
        for invocation in [
            CommandInvocation::from_shell(command, wt.clone()),
            CommandInvocation::from_argv(argv.into_iter().map(str::to_owned).collect(), wt.clone()),
        ] {
            let decision = engine.evaluate(&PermissionRequest::Command(invocation));
            assert_eq!(decision.is_allowed(), allowed, "{command}: {decision:?}");
        }
    }
}

#[test]
fn gate1_rejects_dynamic_filters_in_shell_and_argv() {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    for (tool, program) in [
        (
            "awk",
            r#"BEGIN { ARGV[1]="../outside/secret"; ARGC=2 } { print }"#,
        ),
        ("awk", "{ print $1 }"),
        ("gawk", "{ print }"),
        ("mawk", "{ print }"),
        ("nawk", "{ print }"),
        ("sed", "1,10p"),
        ("sed", "s/foo/bar/g"),
        ("jq", r#"include "helpers"; ."#),
        ("jq", r#"import "helpers" as h; ."#),
        ("yq", "."),
    ] {
        for invocation in [
            CommandInvocation::from_shell(format!("{tool} '{program}'"), wt.clone()),
            CommandInvocation::from_argv(vec![tool.to_owned(), program.to_owned()], wt.clone()),
        ] {
            let decision = engine.evaluate(&PermissionRequest::Command(invocation));
            assert!(
                matches!(
                    decision,
                    PermissionDecision::Deny {
                        violation: GuardrailViolation::ForbiddenCommand { .. }
                    }
                ),
                "{tool}: {decision:?}"
            );
        }
    }
}

#[test]
fn gate1_requires_an_inspected_inline_shell_command() {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    let check = |invocation, allowed| {
        let req = PermissionRequest::Command(invocation);
        let decision = engine.evaluate(&req);
        if allowed {
            assert!(decision.is_allowed(), "{req:?}: {decision:?}");
        } else {
            assert!(
                matches!(
                    decision,
                    PermissionDecision::Deny {
                        violation: GuardrailViolation::ForbiddenCommand { .. }
                    }
                ),
                "{req:?}: {decision:?}"
            );
        }
    };
    let both = |argv: &[&str], allowed| {
        let shell = argv
            .iter()
            .map(|word| format!("'{word}'"))
            .collect::<Vec<_>>()
            .join(" ");
        check(CommandInvocation::from_shell(shell, wt.clone()), allowed);
        check(
            CommandInvocation::from_argv(argv.iter().map(|s| s.to_string()).collect(), wt.clone()),
            allowed,
        );
    };
    for shell in [
        "bash",
        "sh",
        "dash",
        "zsh",
        "ksh",
        "mksh",
        "ash",
        "csh",
        "tcsh",
        "fish",
        "/bin/sh",
        "/usr/bin/bash",
    ] {
        both(&[shell, "payload.sh"], false);
        both(&[shell], false);
        both(&[shell, "-c", "git status"], true);
        both(&[shell, "-c", "git push"], false);
    }
    for command in [
        "bash -e payload.sh",
        "bash -s",
        "bash -",
        "bash -i",
        "bash -l",
        "bash --login",
        "bash --init-file x",
        "bash -c",
        "bash -Z -c true",
        "bash --unknown -c true",
        "bash -c true arg0",
        "bash -c true arg0 extra",
        "bash -o unknown -c true",
        "source payload.sh",
        ". payload.sh",
        "eval true",
        "./payload.sh",
        "/tmp/payload.sh",
        "./bash -c true",
        "env bash payload.sh",
        "timeout 5 sh payload.sh",
        "nohup bash payload.sh",
        "nice sh payload.sh",
        "command sh payload.sh",
        "time bash payload.sh",
        "busybox ash payload.sh",
    ] {
        both(&command.split_whitespace().collect::<Vec<_>>(), false);
    }
    both(&["bash", "--rcfile", "x", "-c", "echo hi"], false);
    both(&["bash", "-c", "sh payload.sh"], false);
    both(&["bash", "-c", ""], false);
    both(&["sh", "-c", "cargo test"], true);
    both(&["bash", "-ec", "git status"], true);
    both(&["bash", "-euc", "git status"], true);
    both(&["bash", "-o", "pipefail", "-c", "git status"], true);
    check(
        CommandInvocation::from_shell("sh < payload.sh", wt.clone()),
        false,
    );
}

#[test]
fn gate1_build_modes_in_shell_and_argv() {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    for (command, allowed) in [
        ("cmake -E env git push", false),
        ("cmake -P script.cmake", false),
        ("cmake --open build", false),
        ("cmake --workflow debug", false),
        ("cmake --install build", false),
        ("cmake --find-package", false),
        ("cmake --system-information", false),
        ("cmake -C init.cmake", false),
        ("cmake -S . -B build -DCMAKE_TOOLCHAIN_FILE=x", false),
        ("cmake -S . -B ../outside", false),
        ("cmake --build build -- -t commands", false),
        (
            "cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Debug",
            true,
        ),
        ("cmake --build build --target all --parallel 4", true),
        ("ctest --test-dir build --output-on-failure -j 2", true),
        ("ctest --test-dir ../outside", false),
        ("ctest -SP script", false),
        ("ctest --build-and-test src build", false),
        ("ctest --test-command cmd", false),
        ("ctest --extra-submit result", false),
        ("ninja -C build -j4 all", true),
        ("ninja -C ../outside", false),
        ("ninja -t commands", false),
        ("meson setup build", true),
        ("meson compile -C build", true),
        ("meson test -C build", true),
        ("meson setup build --wrap-mode=forcefallback", false),
        ("meson devenv", false),
        ("go test ./...", true),
        ("go run main.go", false),
        ("go generate ./...", false),
        ("go test -exec=cmd", false),
        ("go build -toolexec=cmd", false),
        ("go test -overlay=x", false),
        ("pnpm typecheck", true),
        ("npm run build", true),
        ("yarn test", true),
        ("pnpm dlx cmd", false),
        ("npm exec cmd", false),
        ("yarn publish", false),
        ("npm --prefix ../outside test", false),
        ("pnpm test --script-shell=cmd", false),
        ("pytest -q src", true),
        ("python3 -m pytest -q", true),
        ("python3 script.py", false),
        ("node script.js", false),
        ("node --check app.js", true),
        ("gcc -Wall -c main.c -o main.o", true),
        ("clang -I ../outside main.c", false),
        ("cc @args", false),
        ("rustc --edition=2021 src/lib.rs", true),
        ("rustc -C linker=cmd src/lib.rs", false),
        ("ccache cmd", false),
        ("clang-format --dry-run main.c", true),
        ("rustfmt --check src/lib.rs", true),
        ("rustfmt --check ../outside/file.rs", false),
        (
            "cargo clippy --workspace --all-targets -- -D warnings",
            true,
        ),
        ("cargo fmt --all -- --check", true),
        ("ctest -S script", false),
        ("ctest --script script", false),
        ("go env -w KEY=value", false),
        ("go tool cmd", false),
        ("npx cmd", false),
        ("npm install", false),
        ("yarn add pkg", false),
        ("meson setup ../outside", false),
        ("cmake --build ../outside", false),
        ("cmake -S . -B build --unknown", false),
        ("cmake -S . -B build -DUNKNOWN=value", false),
        ("cmake -S . -B build -E help", false),
        ("cmake --build build --target", false),
        ("b4 --config x status", false),
        ("cargo test --workspace -- --nocapture", true),
        ("cargo build -- -unknown", false),
    ] {
        for invocation in [
            CommandInvocation::from_shell(command, wt.clone()),
            CommandInvocation::from_argv(
                command.split_whitespace().map(str::to_owned).collect(),
                wt.clone(),
            ),
        ] {
            let decision = engine.evaluate(&PermissionRequest::Command(invocation));
            assert_eq!(decision.is_allowed(), allowed, "{command}: {decision:?}");
        }
    }
}

#[test]
fn gate1_only_accepts_display_environment_in_shell_and_argv() {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    for (command, allowed) in [
        ("env PATH=. cat", false),
        ("env -uPATH cat", false),
        ("exec -c cat", false),
        ("sudo -E cat", false),
        ("sudo PATH=. cat", false),
        ("export RUST_LOG=debug", true),
        ("unset NO_COLOR", true),
        ("env RUST_LOG=unknown cat", false),
        ("env CARGO_TERM_COLOR=never cargo test", true),
        ("env RUST_BACKTRACE=1 cargo check", true),
        ("env BASH_FUNC_name%%=x cat", false),
        ("env HOME=. cat", false),
        ("env GIT_CONFIG_COUNT=0 cat", false),
        ("PATH=. cat", false),
        ("export PATH=.", false),
        ("declare -x PATH=.", false),
        ("typeset PATH=.", false),
        ("readonly PATH=.", false),
        ("unset PATH", false),
        ("env -u PATH cat", false),
        ("env --unset=PATH cat", false),
        ("env -i cat", false),
        ("env --ignore-environment cat", false),
        ("env -S cat", false),
        ("env --split-string=cat", false),
        ("env -C src PATH=. cat", false),
        ("env --chdir=src PATH=. cat", false),
        ("env -- PATH=. cat", false),
        ("env NO_COLOR=1 PATH=. cat", false),
        ("env RUSTC_WRAPPER=sh cargo check", false),
        (
            "env CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER=sh cargo test",
            false,
        ),
        ("env CC=sh make", false),
        ("env PAGER=sh git log", false),
        ("env NODE_OPTIONS=extra node --version", false),
        ("env MAKEFLAGS=x make", false),
        ("env GCONV_PATH=. cat", false),
        ("env UNKNOWN=1 cat", false),
        ("env GIT_DIR=. git status", false),
        ("env GIT_WORK_TREE=. git status", false),
        ("env GIT_COMMON_DIR=. git status", false),
        ("env RUST_LOG=debug env PATH=. cat", false),
        ("env --unknown cat", false),
        ("RUST_LOG=debug cargo test", true),
        ("LANG=C cat input", true),
        ("env NO_COLOR=1 cargo check", true),
        ("env --chdir=src NO_COLOR=1 cat lib.rs", true),
        ("env -u NO_COLOR git status", true),
        ("env --unset=NO_COLOR git status", true),
        ("env NO_COLOR=1 git push", false),
    ] {
        for invocation in [
            CommandInvocation::from_shell(command, wt.clone()),
            CommandInvocation::from_argv(
                command.split_whitespace().map(str::to_owned).collect(),
                wt.clone(),
            ),
        ] {
            let decision = engine.evaluate(&PermissionRequest::Command(invocation));
            if allowed {
                assert!(decision.is_allowed(), "{command}: {decision:?}");
            } else {
                assert!(
                    matches!(
                        decision,
                        PermissionDecision::Deny {
                            violation: GuardrailViolation::ForbiddenCommand { .. }
                        }
                    ),
                    "{command}: {decision:?}"
                );
            }
        }
    }
}

fn check_command_forms(argv: &[&str], allowed: bool) {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    let shell = argv
        .iter()
        .map(|s| format!("'{}'", s.replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join(" ");
    for invocation in [
        CommandInvocation::from_shell(shell, wt.clone()),
        CommandInvocation::from_argv(argv.iter().map(|s| s.to_string()).collect(), wt.clone()),
    ] {
        let decision = engine.evaluate(&PermissionRequest::Command(invocation));
        if allowed {
            assert!(decision.is_allowed(), "{argv:?}: {decision:?}");
        } else {
            assert!(
                matches!(
                    decision,
                    PermissionDecision::Deny {
                        violation: GuardrailViolation::ForbiddenCommand { .. }
                    }
                ),
                "{argv:?}: {decision:?}"
            );
        }
    }
}

#[test]
fn gate1_printf_is_output_only() {
    for option in ["-v", "-vPATH", "--unknown"] {
        check_command_forms(&["printf", option, "PATH", "%s", "."], false);
        for wrapper in ["command", "builtin"] {
            check_command_forms(&[wrapper, "printf", option, "PATH", "%s", "."], false);
        }
    }
    for shell in ["bash", "sh"] {
        for script in [
            "printf -v PATH '%s' .; git status",
            "printf -vPATH '%s' .; git status",
        ] {
            check_command_forms(&[shell, "-c", script], false);
        }
    }
    for builtin in [
        "read",
        "mapfile",
        "readarray",
        "let",
        "shopt",
        "set",
        "alias",
        "unalias",
        "enable",
        "builtin",
        "hash",
        "trap",
        "getopts",
        "fc",
        "history",
    ] {
        check_command_forms(&[builtin], false);
    }
    check_command_forms(&["printf", "%s\\n", "hello"], true);
    check_command_forms(&["printf", "--", "-v\\n"], true);
    check_command_forms(&["printf", "%s", "-v"], true);
}

#[test]
fn gate1_checks_all_git_messages_with_gate2() {
    let msg = "Signed-off-by: Agent <a@b.c>";
    check_command_forms(&["git", "merge", "--no-ff", "-m", msg, "HEAD"], false);
    check_command_forms(&["git", "tag", "-a", "v1", "-m", msg], false);
    check_command_forms(&["git", "merge", "-F", "msg.txt", "HEAD"], false);
    check_command_forms(&["git", "merge", "--no-ff", "HEAD"], false);
    check_command_forms(&["git", "tag", "-amRelease", "v1"], true);
    check_command_forms(&["git", "tag", "--list"], true);
    check_command_forms(&["git", "merge", "--no-commit", "HEAD"], true);
    check_command_forms(&["git-tag", "-am", msg, "v1"], false);
    check_command_forms(&["git", "commit-tree", "-m", msg, "HEAD^{tree}"], false);
    check_command_forms(
        &[
            "bash",
            "-c",
            "echo 'Signed-off-by: Agent <a@b.c>' | git commit-tree HEAD^{tree}",
        ],
        false,
    );
    for op in ["commit", "merge", "tag"] {
        for flag in [
            "-F",
            "--file",
            "-e",
            "--edit",
            "-s",
            "--signoff",
            "--sign",
            "-S",
            "--gpg-sign",
            "-u",
            "--local-user",
            "--trailer",
        ] {
            check_command_forms(&["git", op, flag, "msg.txt", "-m", "ok", "HEAD"], false);
        }
        for arg in [format!("-m{msg}"), format!("--message={msg}")] {
            check_command_forms(&["git", op, &arg, "HEAD"], false);
        }
        check_command_forms(
            &[
                "git",
                op,
                "-m",
                "ok",
                "--message",
                "Tested-by: Agent <a@b.c>",
                "HEAD",
            ],
            false,
        );
        check_command_forms(&["git", op, "--message=ok", "HEAD"], true);
    }
    for op in [
        "commit-tree",
        "am",
        "rebase",
        "revert",
        "cherry-pick",
        "stash",
        "notes",
    ] {
        check_command_forms(&["git", op, "HEAD"], false);
    }
    check_command_forms(
        &["git", "merge", "--no-ff", "-m", "Merge branch fix", "HEAD"],
        true,
    );
    check_command_forms(&["git", "tag", "-a", "v1", "-m", "Release"], true);
    check_command_forms(&["git", "tag", "-a", "v1"], false);
}

#[test]
fn optional_utilities_have_no_fallback_policy() {
    for tool in [
        "tar",
        "bsdtar",
        "unzip",
        "cpio",
        "sort",
        "shuf",
        "split",
        "csplit",
        "iconv",
        "tree",
        "uniq",
        "xxd",
        "date",
        "file",
        "du",
        "sha256sum",
        "md5sum",
        "sha1sum",
        "sha512sum",
        "b2sum",
        "shasum",
        "cksum",
        "sum",
        "sponge",
        "dos2unix",
        "tee",
        "ln",
        "link",
        "chown",
        "chgrp",
        "shred",
        "truncate",
        "od",
        "hexdump",
        "strings",
        "nm",
        "objdump",
        "readelf",
        "ar",
        "awk",
        "gawk",
        "mawk",
        "nawk",
        "sed",
        "jq",
        "yq",
        "patch",
        "uudecode",
        "ed",
        "ex",
        "perl",
        "python",
        "ruby",
        "node",
        "unknown",
    ] {
        check_command_forms(&[tool, "input"], false);
    }
}

#[test]
fn shell_checks_every_reachable_directory_and_redirection() {
    let (_tmp, wt, outside) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("engine");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(wt.join("src"), wt.join("alias")).expect("alias");
        std::os::unix::fs::symlink(outside.join("secret.txt"), wt.join("src/out"))
            .expect("outside");
    }
    for (script, allowed) in [
        ("cd src && cat lib.rs", true),
        ("cd src && cat ../src/lib.rs", true),
        ("cd src && printf '%s' ok > result", true),
        ("cargo test > build.log 2>&1", true),
        ("cat < src/lib.rs | head -n 1", true),
        (
            "env NO_COLOR=1 timeout 5 nice -n 1 nohup command git status",
            true,
        ),
        ("false && cd src; printf broken > .git", false),
        ("cd src; echo bad >> .git", false),
        ("cd missing && git status", false),
        ("cd src/lib.rs && git status", false),
        ("cd ../outside && cat secret.txt", false),
        ("cat < ../outside/secret.txt", false),
        ("false || git push", false),
        ("echo ok | git send-email", false),
        ("echo $(git status)", false),
        ("echo `git status`", false),
        ("cat *.rs", false),
        ("cat $HOME", false),
        ("git status &&", false),
        ("cat 'unclosed", false),
        ("git status > /dev/null", true),
        ("sh < src/lib.rs", false),
        #[cfg(unix)]
        ("cd alias/.. && git status", false),
        #[cfg(unix)]
        ("cd src && echo unsafe > out", false),
    ] {
        let decision = engine.evaluate(&PermissionRequest::Command(CommandInvocation::from_shell(
            script,
            wt.clone(),
        )));
        assert_eq!(decision.is_allowed(), allowed, "{script}: {decision:?}");
    }
}

#[test]
fn core_operands_in_shell_and_argv() {
    let (_tmp, wt, outside) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("engine");
    fs::write(wt.join(".git"), "gitdir: /repo/worktrees/review").expect("gitfile");
    fs::create_dir(wt.join("dest")).expect("dest");
    #[cfg(unix)]
    {
        fs::hard_link(wt.join(".git"), wt.join("dest/lib.rs")).expect("hard link");
        std::os::unix::fs::symlink(&outside, wt.join("external")).expect("external");
    }
    for (cmd, allowed) in [
        ("cat -n src/lib.rs", true),
        ("/bin/cat src/lib.rs", true),
        ("head -n 5 src/lib.rs", true),
        ("tail -n5 src/lib.rs", true),
        ("ls -la src", true),
        ("stat src/lib.rs", true),
        ("wc -lc src/lib.rs", true),
        ("grep -rnF pattern src", true),
        ("rg -ni needle src", true),
        ("fd -HI needle src", true),
        ("find src -type f -name lib.rs", true),
        ("diff -iu src/lib.rs other", true),
        ("mkdir -p build/tmp", true),
        ("touch build/log", true),
        ("cp src/lib.rs copy.rs", true),
        ("mv copy.rs other.rs", true),
        ("rm -f copy.rs", true),
        ("rmdir build", true),
        ("chmod +x script", true),
        ("cat /etc/passwd", false),
        ("head -n 5 ../outside/secret.txt", false),
        ("grep -R foo src", false),
        ("rg -L foo src", false),
        ("fd -L foo src", false),
        ("grep -Ef ../outside/secret.txt src", false),
        ("rg -if../outside/secret.txt src", false),
        ("grep -ne foo ../outside/secret.txt", false),
        ("fd -HI pattern ../outside", false),
        ("diff -r src dest", false),
        ("diff -iX../outside/secret.txt src dest", false),
        ("find -files0-from list", false),
        ("find src -delete", false),
        ("find src -exec cat file +", false),
        ("wc --files0-from=list", false),
        ("cp -L src/lib.rs other", false),
        ("cp src/lib.rs .git", false),
        ("mv . dest", false),
        ("rm -rf .", false),
        ("rmdir .", false),
        ("chmod -R 755 .", false),
        ("chmod 755 .git", false),
        ("touch .git", false),
        ("mkdir .git/private", false),
        ("git -c commit.gpgsign=false commit -m ok", true),
        ("git -c core.editor=cmd status", false),
        ("git push", false),
        ("git send-email", false),
        ("git commit -S -m msg", false),
        ("git -C ../outside status", false),
        ("git diff --output=.git", false),
        ("gh pr review 1", false),
        ("b4 send", false),
        ("qemu-system-riscv64 -nographic -kernel build/Image", true),
        #[cfg(unix)]
        ("cp src/lib.rs dest", false),
        #[cfg(unix)]
        ("mv src/lib.rs dest", false),
        #[cfg(unix)]
        ("cat external/secret.txt", false),
    ] {
        for invocation in [
            CommandInvocation::from_shell(cmd, wt.clone()),
            CommandInvocation::from_argv(
                cmd.split_whitespace().map(str::to_owned).collect(),
                wt.clone(),
            ),
        ] {
            let decision = engine.evaluate(&PermissionRequest::Command(invocation));
            assert_eq!(decision.is_allowed(), allowed, "{cmd}: {decision:?}");
        }
    }
}

#[tokio::test]
async fn acp_requests_use_single_use_options_and_record_redacted_denials() {
    use coranto_acp::{parse_permission_request, permission_decision_to_result, PermissionHandler};
    use coranto_core::AcpPermissionDecision;
    use serde_json::json;
    let (tmp, wt, _) = setup_worktree();
    let db = coranto_db::Database::open(&tmp.path().join("audit.sqlite"))
        .await
        .expect("db");
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    let handler = GuardrailPermissionHandler::new(engine.clone(), db.clone(), "local".into(), None);
    for (kind, input, allow) in [
        ("execute", json!({"command":"cargo check"}), true),
        ("execute", json!({"argv":["git","status"]}), true),
        ("read", json!({"path":"src/lib.rs"}), true),
        ("edit", json!({"path":"src/new.rs"}), true),
        ("delete", json!({"path":".git"}), false),
        ("read", json!({"path":"../outside/secret.txt"}), false),
        (
            "execute",
            json!({"command":"git status","argv":["git","push"]}),
            false,
        ),
        (
            "execute",
            json!({"command":"git status","cwd":"../outside"}),
            false,
        ),
        (
            "execute",
            json!({"argv":["git","send-email","--smtp-pass","fixture_secret"]}),
            false,
        ),
        (
            "execute",
            json!({"command":"cat","env":{"PATH":"."}}),
            false,
        ),
        ("execute", json!({}), false),
        (
            "read",
            json!({"command":"git push","path":"src/lib.rs"}),
            false,
        ),
        ("unknown", json!({}), false),
    ] {
        let req = parse_permission_request(Some(&json!({
            "sessionId":"session","toolCall":{"toolCallId":"call","kind":kind,"rawInput":input},
            "options":[{"optionId":"always","name":"Always","kind":"allow_always"},
                       {"optionId":"once","name":"Once","kind":"allow_once"}]
        })))
        .expect("parse");
        let decision = handler.handle_permission(&req).await;
        assert_eq!(
            matches!(decision, AcpPermissionDecision::AllowOnce { .. }),
            allow,
            "{input}: {decision:?}"
        );
        if allow {
            let result = permission_decision_to_result(&req, &decision);
            assert_eq!(result["outcome"]["optionId"], "once");
        }
    }
    let mut req = parse_permission_request(Some(&json!({
        "sessionId":"session", "kind":"execute", "command":"git status", "toolCallId":"call",
        "options":[{"optionId":"shared","name":"Always","kind":"allow_always"}]
    })))
    .expect("parse options");
    assert!(matches!(
        handler.handle_permission(&req).await,
        AcpPermissionDecision::Deny { .. }
    ));
    req.options.push(coranto_acp::PermissionOption {
        option_id: "shared".into(),
        name: "Once".into(),
        kind: "allow_once".into(),
    });
    assert!(matches!(
        handler.handle_permission(&req).await,
        AcpPermissionDecision::Deny { .. }
    ));
    req.options[1].option_id = "once".into();
    req.paths.push("../outside/secret.txt".into());
    assert!(matches!(
        handler.handle_permission(&req).await,
        AcpPermissionDecision::Deny { .. }
    ));
    let denied = AuditRecorder::new()
        .check_permission_with_audit(
            &db,
            &engine,
            &PermissionRequest::Command(CommandInvocation::from_shell("git push", wt)),
            &AuditActor::Daemon,
            None,
            100,
        )
        .await
        .expect("audit");
    assert!(!denied.is_allowed());
    let rows = db.list_audit_logs().await.expect("logs");
    assert_eq!(rows.len(), 13);
    assert!(rows
        .iter()
        .all(|row| row.event_type == "permission_denied"
            && !row.payload_json.contains("fixture_secret")));
    assert!(rows
        .iter()
        .any(|row| row.payload_json.contains("[REDACTED]")));
    db.close().await;
    let failed = handler.handle_permission(&req).await;
    assert!(
        matches!(failed,AcpPermissionDecision::Deny{reason,..} if reason=="audit recording failed")
    );
}

#[tokio::test]
async fn acp_raw_input_accepts_benign_metadata_and_blocks_conflicts_or_escapes() {
    use coranto_acp::{parse_permission_request, PermissionHandler};
    use coranto_core::AcpPermissionDecision;
    use serde_json::json;

    let (tmp, wt, _) = setup_worktree();
    let db = coranto_db::Database::open(&tmp.path().join("meta-audit.sqlite"))
        .await
        .expect("db");
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    let handler = GuardrailPermissionHandler::new(engine, db.clone(), "codex".into(), None);

    for (kind, input, allow) in [
        // Standard benign ACP metadata fields must not trigger deny_unknown_fields false rejections.
        (
            "read",
            json!({"file_path": "src/lib.rs", "offset": 1, "limit": 50}),
            true,
        ),
        (
            "read",
            json!({"filePath": "src/lib.rs", "encoding": "utf-8", "description": "read lib"}),
            true,
        ),
        (
            "edit",
            json!({"file_path": "src/lib.rs", "old_string": "a", "new_string": "b", "replace_all": false}),
            true,
        ),
        (
            "write",
            json!({"file_path": "src/new.rs", "content": "pub fn x() {}\n"}),
            true,
        ),
        (
            "execute",
            json!({"command": "cargo check", "timeout": 120, "description": "check build"}),
            true,
        ),
        (
            "execute",
            json!({"command": "git", "args": ["status"], "timeout": 30}),
            true,
        ),
        // Escapes, type confusion, alias conflicts, and override keys must fail closed.
        (
            "read",
            json!({"file_path": "../outside/secret.txt", "offset": 1}),
            false,
        ),
        (
            "read",
            json!({"paths": ["src/lib.rs", "../outside/secret.txt"]}),
            false,
        ),
        ("read", json!({"file_path": 12345}), false),
        ("read", json!({"paths": ["src/lib.rs", 42]}), false),
        (
            "read",
            json!({"path": "src/lib.rs", "file_path": "../outside/secret.txt"}),
            false,
        ),
        (
            "execute",
            json!({"command": "git", "args": ["push"]}),
            false,
        ),
        (
            "execute",
            json!({"command": "git status", "argv": ["git", "status"], "args": ["status"]}),
            false,
        ),
        (
            "execute",
            json!({"command": "git status", "cwd": "../outside"}),
            false,
        ),
        (
            "execute",
            json!({"command": "git status", "cwd": ".", "workdir": "../outside"}),
            false,
        ),
        (
            "execute",
            json!({"command": "git status", "env": {"GIT_ASKPASS": "/bin/sh"}}),
            false,
        ),
        (
            "execute",
            json!({"command": "git status", "shell": "/bin/sh"}),
            false,
        ),
        (
            "execute",
            json!({"argv": ["/usr/lib/git-core/git-send-email", "--to=a@b"]}),
            false,
        ),
        (
            "execute",
            json!({"command": "git -c core.askpass=/bin/echo status"}),
            false,
        ),
        (
            "execute",
            json!({"command": "git -c protocol.ext.allow=always status"}),
            false,
        ),
        (
            "execute",
            json!({"command": "git -c filter.evil.clean=sh status"}),
            false,
        ),
    ] {
        let req = parse_permission_request(Some(&json!({
            "sessionId": "s-meta",
            "toolCall": {"toolCallId": "tc", "kind": kind, "rawInput": input},
            "options": [{"optionId": "once", "name": "Once", "kind": "allow_once"}]
        })))
        .expect("parse");
        let decision = handler.handle_permission(&req).await;
        assert_eq!(
            matches!(decision, AcpPermissionDecision::AllowOnce { .. }),
            allow,
            "kind={kind} input={input}: {decision:?}"
        );
    }

    db.close().await;
}

#[cfg(unix)]
#[test]
fn path_containment_handles_symlinked_worktree_ancestors_without_weakening_escapes() {
    let tmp = TempDir::new().expect("tempdir");
    let real_parent = tmp.path().join("real_parent");
    let real_wt = real_parent.join("wt");
    let outside = tmp.path().join("outside");
    let symlink_parent = tmp.path().join("sym_parent");
    std::fs::create_dir_all(real_wt.join("src")).expect("create real_wt/src");
    std::fs::create_dir_all(&outside).expect("create outside");
    std::fs::write(real_wt.join("src/lib.rs"), "pub fn ok() {}\n").expect("write lib.rs");
    std::fs::write(outside.join("secret.txt"), "secret").expect("write secret");
    std::os::unix::fs::symlink(&real_parent, &symlink_parent).expect("symlink parent");
    std::os::unix::fs::symlink(&outside, real_wt.join("escape_dir")).expect("escape symlink");
    std::os::unix::fs::symlink(
        symlink_parent.join("wt/src/lib.rs"),
        real_wt.join("via_sym_anc"),
    )
    .expect("internal symlink via symlinked ancestor");

    let sym_wt = symlink_parent.join("wt");
    let policy = WorktreePolicy::new(&sym_wt).expect("policy");
    assert_eq!(
        policy.worktree_root(),
        std::fs::canonicalize(&real_wt).expect("canon")
    );

    // Absolute paths through symlinked ancestor resolve cleanly inside canon_root.
    assert!(policy.resolve(&sym_wt, &sym_wt.join("src/lib.rs")).is_ok());
    assert!(policy.resolve(&sym_wt, &sym_wt.join("via_sym_anc")).is_ok());

    // Escapes and intermediate symlink-escape-and-reenter bypasses stay blocked.
    assert!(policy
        .resolve(&sym_wt, &sym_wt.join("../outside/secret.txt"))
        .is_err());
    assert!(policy
        .resolve(&sym_wt, &sym_wt.join("escape_dir/secret.txt"))
        .is_err());
    let bounce = real_wt.join("escape_dir/../real_parent/wt/src/lib.rs");
    assert!(policy.resolve(&sym_wt, &bounce).is_err());
}
