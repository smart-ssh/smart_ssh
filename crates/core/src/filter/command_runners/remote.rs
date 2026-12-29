//! Programs that run a command on another host, in a container or a
//! machine: `ssh`, `mosh`, `pdsh`, `kubectl`, `docker`/`podman`,
//! `machinectl`, `ansible`.

use super::{
    braces_may_hold_option, program_name, walk, Found, Walked, Words, FOREIGN_SYNTAX, READS_STDIN,
};
use crate::filter::wrapper_options::OptionTable;

const SSH_OPTIONS: OptionTable = OptionTable {
    short_value: "BbcDEeFIiJLlmOoPpQRSWw",
    short_optional: "",
    short_flags: "46AaCfGgKkMNnqsTtVvXxYy",
    long: &[],
};

/// `ssh -o` keys (lower case) whose value is a program or command line `ssh`
/// starts on the machine it runs on. `LocalCommand` counts without
/// `PermitLocalCommand`, which the configuration file may set.
const SSH_LOCAL_COMMAND_KEYS: &[&str] = &[
    "proxycommand",
    "localcommand",
    "knownhostscommand",
    "xauthlocation",
];

/// `ssh -o` keys that make `ssh` run code from a file (a library, further
/// settings). Current versions refuse `Match` and `Include` as an option.
const SSH_FILE_KEYS: &[&str] = &[
    "pkcs11provider",
    "smartcarddevice",
    "securitykeyprovider",
    "match",
    "include",
];

/// Key (lower case) and value of an `ssh -o` value, as `ssh` reads them: the
/// key may be quoted in whole or from some letter on, and then ends with the
/// closing quote; blanks and `=` around it and an empty key (`""`) in front
/// of it are skipped.
fn ssh_setting(text: &str) -> (String, &str) {
    let blank = |c: char| c == '=' || c.is_whitespace();
    let mut key = String::new();
    let mut rest = text.trim_start_matches(blank);
    while key.is_empty() && !rest.is_empty() {
        let end = rest
            .find(|c: char| c == '"' || blank(c))
            .unwrap_or(rest.len());
        key.push_str(&rest[..end]);
        rest = &rest[end..];
        if let Some(quoted) = rest.strip_prefix('"') {
            let (quoted, after) = quoted.split_once('"').unwrap_or((quoted, ""));
            key.push_str(quoted);
            rest = after;
        }
        rest = rest.trim_start_matches(blank);
    }
    (key.to_ascii_lowercase(), rest.trim_end())
}

/// Whether `text` holds a character a shell acts on. Older versions of `ssh`
/// put a host, user or jump host unchecked into the command line of a proxy
/// or local command.
fn has_shell_syntax(text: &str) -> bool {
    text.contains([
        ';', '|', '&', '`', '(', ')', '<', '>', '\'', '"', '\\', '\n',
    ])
}

/// `ssh [options] destination [command [args]]`: the words after the
/// destination are joined and run by the remote shell; options may also
/// follow the destination. Without a command (and without `-N`, `-W`, …)
/// the remote shell reads its commands from stdin. A program an option
/// starts on this side needs a rule of its own.
pub(super) fn ssh(words: &Words, found: &mut Found) {
    let len = words.len();
    let first = walk(words, 1, len, &SSH_OPTIONS, false);
    let mut opts = first.opts;
    let mut unknown = first.unknown;
    let destination = (first.end < len).then_some(first.end);
    let mut command = len;
    if let Some(destination) = destination {
        let again = walk(words, destination + 1, len, &SSH_OPTIONS, false);
        unknown |= again.unknown;
        command = again.end;
        opts.extend(again.opts);
    }
    found.unsure_if(unknown);
    let before_command = words.words.get(1..=command.min(len - 1));
    let braces = before_command.is_some_and(|words| words.iter().any(braces_may_hold_option));
    found.unsure_if(braces);
    let mut remote_command = false;
    let mut local_command = false;
    // Values that a proxy or local command may take in (`%h`, `%r`, …).
    let mut inserted = vec![destination.map_or("", |at| words.text(at)).to_string()];
    for opt in &opts {
        let Some(value) = opt.value.as_deref() else {
            continue;
        };
        let (key, value) = match opt.name.as_str() {
            "o" => ssh_setting(value),
            // Another configuration file may hold any setting.
            "F" => {
                let known = ["none", "/dev/null", "/etc/ssh/ssh_config"].contains(&value);
                found.unsure_if(!known);
                continue;
            }
            "I" => ("pkcs11provider".to_string(), value),
            "J" => ("proxyjump".to_string(), value),
            "l" => ("user".to_string(), value),
            _ => continue,
        };
        // An expansion leaves open which setting it is.
        found.unsure_if(key.contains(['$', '`', '{', '*', '?', '[']));
        if value.eq_ignore_ascii_case("none") {
            continue;
        }
        if key == "remotecommand" {
            remote_command = true;
            found.code(value);
        } else if SSH_LOCAL_COMMAND_KEYS.contains(&key.as_str()) {
            local_command = true;
            found.own_code(value);
        } else if SSH_FILE_KEYS.contains(&key.as_str()) {
            // `internal`: the support for security keys built into `ssh`.
            found.unsure_if(key != "securitykeyprovider" || value != "internal");
        } else {
            found.unsure_if(key == "proxyjump" && has_shell_syntax(value));
            inserted.push(value.to_string());
        }
    }
    found.unsure_if(local_command && inserted.iter().any(|value| has_shell_syntax(value)));
    if command < len {
        found.code(words.joined(command, len));
    } else if destination.is_some()
        && !remote_command
        && !opts
            .iter()
            .any(|opt| ["N", "W", "O", "G", "V", "Q"].contains(&opt.name.as_str()))
    {
        found.unsure(READS_STDIN);
    }
}

const MOSH_OPTIONS: OptionTable = OptionTable {
    short_value: "p",
    short_optional: "",
    short_flags: "an46o",
    long: &[
        ("client", true),
        ("server", true),
        ("ssh", true),
        ("predict", true),
        ("port", true),
        ("family", true),
        ("bind-server", true),
        ("experimental-remote-ip", true),
        ("no-ssh-pty", false),
        ("no-init", false),
        ("local", false),
        ("predict-overwrite", false),
        ("help", false),
        ("version", false),
    ],
};

/// `mosh [options] host [--] [command…]`: the command runs on the host.
/// `--ssh` and `--client` name programs `mosh` starts on its own side, so
/// each needs a rule of its own; `--server` names one on the host. With
/// `--local` the server and the command run on this side as well. Options are
/// also read behind the host, up to `--`.
pub(super) fn mosh(words: &Words, found: &mut Found) {
    let options = walk(words, 1, usize::MAX, &MOSH_OPTIONS, true);
    found.unsure_if(options.unknown);
    found.unsure_if(words.words.iter().any(braces_may_hold_option));
    for code in options.values(&["ssh", "client"]) {
        found.own_code(code);
    }
    let local = options.opts.iter().any(|opt| opt.name == "local");
    let mut on_host = |code: String| {
        if local {
            found.own_code(code);
        } else {
            found.code(code);
        }
    };
    for code in options.values(&["server"]) {
        on_host(code.to_string());
    }
    let mut command = walk(words, 1, usize::MAX, &MOSH_OPTIONS, false).end + 1;
    if words.text(command) == "--" {
        command += 1;
    }
    if command < words.len() {
        on_host(words.joined(command, words.len()));
    }
}

const PDSH_OPTIONS: OptionTable = OptionTable {
    short_value: "wxgXltufRMmF",
    short_optional: "",
    short_flags: "aAibqSdNLhV",
    long: &[],
};

/// `pdsh [options] command…`: the command runs on each host; without one,
/// pdsh reads commands from stdin.
pub(super) fn pdsh(words: &Words, found: &mut Found) {
    let walked = walk(words, 1, usize::MAX, &PDSH_OPTIONS, false);
    found.unsure_if(walked.unknown);
    if walked.end < words.len() {
        found.code(words.joined(walked.end, words.len()));
    } else {
        found.unsure(READS_STDIN);
    }
}

/// `kubectl exec|run|debug … -- command…`: the command after `--` runs
/// directly in the container. `kubectl exec POD command` without `--` is
/// an older form whose command cannot be told from options for sure.
pub(super) fn kubectl(words: &Words, found: &mut Found) {
    let len = words.len();
    let Some(sub) = (1..len).find(|&i| matches!(words.text(i), "exec" | "run" | "debug")) else {
        return;
    };
    let short = |letter: char| {
        (sub + 1..len).any(|i| {
            let text = words.text(i);
            text.starts_with('-') && !text.starts_with("--") && text.contains(letter)
        })
    };
    let long = |name: &str| {
        (sub + 1..len)
            .any(|i| words.text(i).starts_with(name) && !words.text(i).ends_with("=false"))
    };
    // With a terminal (`-it`), piped input is refused.
    let stdin = (short('i') || long("--stdin")) && !(short('t') || long("--tty"));
    match (sub + 1..len).find(|&i| words.text(i) == "--") {
        Some(dashes) => found.code(words.raw(dashes + 1, len)),
        None if words.text(sub) == "exec" => found.unsure_if(sub + 2 < len),
        // The image's own command, with stdin attached.
        None if stdin => found.unsure(READS_STDIN),
        None => {}
    }
}

/// Options in front of a `docker`/`podman` subcommand.
const CONTAINER_GLOBAL_OPTIONS: OptionTable = OptionTable {
    short_value: "Hcl",
    short_optional: "",
    short_flags: "Dvh",
    long: &[
        ("host", true),
        ("context", true),
        ("log-level", true),
        ("config", true),
        ("tlscacert", true),
        ("tlscert", true),
        ("tlskey", true),
        ("tls", false),
        ("tlsverify", false),
        ("debug", false),
        ("version", false),
        ("help", false),
        ("url", true),
        ("connection", true),
        ("identity", true),
        ("root", true),
        ("runroot", true),
        ("storage-driver", true),
        ("storage-opt", true),
        ("cgroup-manager", true),
        ("events-backend", true),
        ("hooks-dir", true),
        ("imagestore", true),
        ("module", true),
        ("network-cmd-path", true),
        ("network-config-dir", true),
        ("out", true),
        ("registries-conf", true),
        ("runtime", true),
        ("runtime-flag", true),
        ("ssh", true),
        ("tmpdir", true),
        ("volumepath", true),
        ("remote", false),
        ("transient-store", false),
        ("noout", false),
        ("syslog", false),
    ],
};

const CONTAINER_EXEC_OPTIONS: OptionTable = OptionTable {
    short_value: "euw",
    short_optional: "",
    short_flags: "ditlT",
    long: &[
        ("detach", false),
        ("detach-keys", true),
        ("env", true),
        ("env-file", true),
        ("interactive", false),
        ("privileged", false),
        ("tty", false),
        ("user", true),
        ("workdir", true),
        ("latest", false),
        ("preserve-fds", true),
        ("preserve-fd", true),
        ("index", true),
        ("no-TTY", false),
        ("help", false),
    ],
};

const CONTAINER_RUN_OPTIONS: OptionTable = OptionTable {
    short_value: "acehlmpuvw",
    short_optional: "",
    short_flags: "dqitPT",
    long: &[
        ("add-host", true),
        ("annotation", true),
        ("attach", true),
        ("blkio-weight", true),
        ("blkio-weight-device", true),
        ("build", false),
        ("cap-add", true),
        ("cap-drop", true),
        ("cgroup-parent", true),
        ("cgroupns", true),
        ("cidfile", true),
        ("cpu-period", true),
        ("cpu-quota", true),
        ("cpu-rt-period", true),
        ("cpu-rt-runtime", true),
        ("cpu-shares", true),
        ("cpus", true),
        ("cpuset-cpus", true),
        ("cpuset-mems", true),
        ("detach", false),
        ("detach-keys", true),
        ("device", true),
        ("device-cgroup-rule", true),
        ("device-read-bps", true),
        ("device-read-iops", true),
        ("device-write-bps", true),
        ("device-write-iops", true),
        ("disable-content-trust", false),
        ("dns", true),
        ("dns-option", true),
        ("dns-search", true),
        ("domainname", true),
        ("entrypoint", true),
        ("env", true),
        ("env-file", true),
        ("expose", true),
        ("gpus", true),
        ("group-add", true),
        ("health-cmd", true),
        ("health-interval", true),
        ("health-retries", true),
        ("health-start-interval", true),
        ("health-start-period", true),
        ("health-timeout", true),
        ("help", false),
        ("hostname", true),
        ("init", false),
        ("interactive", false),
        ("ip", true),
        ("ip6", true),
        ("ipc", true),
        ("isolation", true),
        ("kernel-memory", true),
        ("label", true),
        ("label-file", true),
        ("link", true),
        ("link-local-ip", true),
        ("log-driver", true),
        ("log-opt", true),
        ("mac-address", true),
        ("memory", true),
        ("memory-reservation", true),
        ("memory-swap", true),
        ("memory-swappiness", true),
        ("mount", true),
        ("name", true),
        ("net", true),
        ("net-alias", true),
        ("network", true),
        ("network-alias", true),
        ("no-deps", false),
        ("no-healthcheck", false),
        ("no-TTY", false),
        ("oom-kill-disable", false),
        ("oom-score-adj", true),
        ("pid", true),
        ("pids-limit", true),
        ("platform", true),
        ("privileged", false),
        ("publish", true),
        ("publish-all", false),
        ("pull", true),
        ("quiet", false),
        ("quiet-pull", false),
        ("read-only", false),
        ("remove-orphans", false),
        ("restart", true),
        ("rm", false),
        ("runtime", true),
        ("security-opt", true),
        ("service-ports", false),
        ("shm-size", true),
        ("sig-proxy", false),
        ("stop-signal", true),
        ("stop-timeout", true),
        ("storage-opt", true),
        ("sysctl", true),
        ("tmpfs", true),
        ("tty", false),
        ("ulimit", true),
        ("use-aliases", false),
        ("use-api-socket", false),
        ("user", true),
        ("userns", true),
        ("uts", true),
        ("volume", true),
        ("volume-driver", true),
        ("volumes-from", true),
        ("workdir", true),
    ],
};

/// `docker`/`podman [options] [container] exec|run|create …` and `compose`:
/// the command after the container or image runs directly in it, behind
/// `--entrypoint` if one is given; `--health-cmd` runs in a shell.
pub(super) fn docker(words: &Words, from: usize, found: &mut Found) {
    let walked = walk(words, from, usize::MAX, &CONTAINER_GLOBAL_OPTIONS, false);
    found.unsure_if(walked.unknown);
    let mut sub = walked.end;
    if words.text(sub) == "container" {
        sub += 1;
    }
    match words.text(sub) {
        "compose" => compose(words, sub + 1, found),
        "exec" => container_command(words, sub + 1, &CONTAINER_EXEC_OPTIONS, found),
        "run" | "create" => container_command(words, sub + 1, &CONTAINER_RUN_OPTIONS, found),
        // Input goes to the container's own command.
        "attach" if !(sub + 1..words.len()).any(|i| words.text(i) == "--no-stdin") => {
            found.unsure(READS_STDIN);
        }
        "start" => {
            let interactive = (sub + 1..words.len()).any(|i| {
                let text = words.text(i);
                text == "--interactive"
                    || (text.starts_with('-') && !text.starts_with("--") && text.contains('i'))
            });
            if interactive {
                found.unsure(READS_STDIN);
            }
        }
        _ => {}
    }
}

const COMPOSE_OPTIONS: OptionTable = OptionTable {
    short_value: "fp",
    short_optional: "",
    short_flags: "h",
    long: &[
        ("file", true),
        ("project-name", true),
        ("profile", true),
        ("env-file", true),
        ("project-directory", true),
        ("ansi", true),
        ("parallel", true),
        ("progress", true),
        ("compatibility", false),
        ("dry-run", false),
        ("all-resources", false),
        ("help", false),
    ],
};

/// `docker compose`/`docker-compose [options] exec|run [options] service
/// command…`.
pub(super) fn compose(words: &Words, from: usize, found: &mut Found) {
    let walked = walk(words, from, usize::MAX, &COMPOSE_OPTIONS, false);
    found.unsure_if(walked.unknown);
    let sub = walked.end;
    match words.text(sub) {
        "exec" => container_command(words, sub + 1, &CONTAINER_EXEC_OPTIONS, found),
        "run" => container_command(words, sub + 1, &CONTAINER_RUN_OPTIONS, found),
        _ => {}
    }
}

/// Whether `-t`/`--tty` is set (not `--tty=false`).
fn has_tty(walked: &Walked) -> bool {
    walked
        .opts
        .iter()
        .any(|opt| (opt.name == "t" || opt.name == "tty") && opt.value.as_deref() != Some("false"))
}

fn container_command(words: &Words, from: usize, table: &OptionTable, found: &mut Found) {
    let walked = walk(words, from, usize::MAX, table, false);
    found.unsure_if(walked.unknown);
    for code in walked.values(&["health-cmd"]) {
        found.code(code);
    }
    // `podman exec --latest` names no container.
    let latest =
        walked.has(&["latest"]) || (walked.has(&["l"]) && !table.short_value.contains('l'));
    let container = usize::from(!latest);
    let command = words.raw(walked.end + container, words.len());
    match walked.values(&["entrypoint"]).last() {
        Some(entrypoint) => found.code(format!("{entrypoint} {command}").trim().to_string()),
        None if !command.is_empty() => found.code(command),
        // The image's own command, with stdin attached (with a terminal,
        // `-it`, piped input is refused).
        None if walked.has(&["i", "interactive"]) && !has_tty(&walked) => {
            found.unsure(READS_STDIN);
        }
        None => {}
    }
}

const MACHINECTL_OPTIONS: OptionTable = OptionTable {
    short_value: "pHMoEsn",
    short_optional: "",
    short_flags: "alqh",
    long: &[
        ("property", true),
        ("host", true),
        ("machine", true),
        ("output", true),
        ("setenv", true),
        ("signal", true),
        ("uid", true),
        ("kill-whom", true),
        ("lines", true),
        ("verify", true),
        ("format", true),
        ("max-addresses", true),
        ("runner", true),
        ("all", false),
        ("value", false),
        ("full", false),
        ("mkdir", false),
        ("read-only", false),
        ("quiet", false),
        ("force", false),
        ("no-pager", false),
        ("no-legend", false),
        ("no-ask-password", false),
        ("system", false),
        ("user", false),
        ("help", false),
        ("version", false),
    ],
};

/// `machinectl [options] shell [options] [user@]machine command…`: the
/// command runs directly in the machine.
pub(super) fn machinectl(words: &Words, found: &mut Found) {
    let Some(shell) = (1..words.len()).find(|&i| words.text(i) == "shell") else {
        return;
    };
    let walked = walk(words, shell + 1, usize::MAX, &MACHINECTL_OPTIONS, false);
    found.unsure_if(walked.unknown);
    if walked.end + 1 < words.len() {
        found.code(words.raw(walked.end + 1, words.len()));
    } else {
        found.unsure(READS_STDIN);
    }
}

const ANSIBLE_OPTIONS: OptionTable = OptionTable {
    short_value: "aBPefilMmtTuc",
    short_optional: "",
    short_flags: "okKbCDvh",
    long: &[
        ("args", true),
        ("background", true),
        ("poll", true),
        ("extra-vars", true),
        ("forks", true),
        ("inventory", true),
        ("limit", true),
        ("module-path", true),
        ("module-name", true),
        ("tree", true),
        ("timeout", true),
        ("user", true),
        ("connection", true),
        ("become-method", true),
        ("become-user", true),
        ("private-key", true),
        ("key-file", true),
        ("ssh-common-args", true),
        ("sftp-extra-args", true),
        ("scp-extra-args", true),
        ("ssh-extra-args", true),
        ("vault-id", true),
        ("vault-password-file", true),
        ("playbook-dir", true),
        ("task-timeout", true),
        ("one-line", false),
        ("ask-pass", false),
        ("ask-become-pass", false),
        ("become", false),
        ("check", false),
        ("diff", false),
        ("verbose", false),
        ("list-hosts", false),
        ("syntax-check", false),
        ("ask-vault-password", false),
        ("version", false),
        ("help", false),
    ],
};

/// Ansible modules whose arguments are a command line.
const ANSIBLE_COMMAND_MODULES: &[&str] = &["command", "shell", "raw", "script"];
const ANSIBLE_WINDOWS_MODULES: &[&str] = &["win_shell", "win_command", "psexec"];

/// `ansible pattern [-m command|shell|raw|script] -a ARGS`: the arguments of
/// these modules are a command line run on each host.
pub(super) fn ansible(words: &Words, found: &mut Found) {
    let walked = walk(words, 1, usize::MAX, &ANSIBLE_OPTIONS, true);
    found.unsure_if(walked.unknown);
    let module = walked
        .values(&["m", "module-name"])
        .last()
        .map_or_else(|| "command".to_string(), program_name);
    let module = module.rsplit('.').next().unwrap_or_default();
    let windows = ANSIBLE_WINDOWS_MODULES.contains(&module);
    if !windows && !ANSIBLE_COMMAND_MODULES.contains(&module) {
        return;
    }
    for code in walked.values(&["a", "args"]) {
        found.code(code);
        if windows {
            found.unsure(FOREIGN_SYNTAX);
        }
    }
}
