//! Issue #1725: more destructive command families are red, more credential
//! files count as secret paths. One positive and one near-miss per family.

use super::classifier::RuleBasedRiskClassifier;
use super::secret_read::secret_path_read_reason;
use super::types::RiskLevel;

fn classify(command: &str) -> super::types::RiskAssessment {
    RuleBasedRiskClassifier.classify(command)
}

const FAMILIES: &[&str] = &[
    "shred -u /var/log/auth.log",
    "wipefs -a /dev/sdb",
    "truncate -s 0 /var/log/syslog",
    "truncate -s0 /var/log/syslog",
    "truncate --size=0 /var/log/syslog",
    "truncate -c -s 10 /data/db",
    "truncate --siz=0 /var/log/syslog",
    "truncate --s=0 /var/log/syslog",
    "truncate --s 0 /var/log/syslog",
    "truncate --si 0 /var/log/syslog",
    "truncate -s-1G /data/db",
    "find /x -mtime +7 -delete",
    "find . -delete",
    "blkdiscard /dev/nvme0n1",
    "sgdisk --zap-all /dev/sda",
    "sgdisk --zap /dev/sda",
    "sgdisk -Z /dev/sda",
    "sgdisk -Zo /dev/sda",
    "sgdisk -oZ /dev/sda",
    "mke2fs /dev/sdb1",
    "mkswap /dev/sdb2",
    "lvremove -f vg/data",
    "vgremove vg",
    "pvremove /dev/sdb",
    "lvm lvremove -f vg/data",
    "lvm vgremove vg",
    "lvm pvremove /dev/sdb",
    "zpool destroy tank",
    "zfs destroy -r tank/data",
    "dd of=/dev/sdb if=/tmp/img",
    "dd bs=1M of=/dev/sdb if=/tmp/img",
    "dd \"of=/dev/sdb\" if=/tmp/img",
    "dd 'of=/dev/sdb' if=/tmp/img",
    "dd of=\"/dev/sda\" if=x",
    "dd if=x of='/dev/sda'",
    "/usr/sbin/wipefs -a /dev/sdb",
    "mysql -e \"DROP DATABASE shop\"",
    "psql -c \"truncate table orders\"",
    "psql -c 'DROP TABLE users'",
    "mysql -e \"drop schema s\"",
    "psql <<< \"drop table users;\"",
    "echo \"drop table x\" | mysql",
    "sqlite3 app.db 'DROP TABLE t'",
    "mysqlsh -e \"drop database x\"",
    "cockroach sql -e 'drop database x'",
    "git commit -m 'drop table x'",
    "echo \"drop table t\" | psql",
    "grep x f | psql -c \"drop table t\"",
    "grep x f; echo 'drop table t'",
    "cat <<< \"drop table users\" | psql",
    "awk 'BEGIN{print \"drop table t\"}' | psql",
    "cat <<< \"drop table t\" |& psql",
    "cat <<< \"drop table t\" 2>&1 | psql",
    "cat <<< \"drop table t;\" | psql",
    "head -c 99 <<< 'DROP TABLE t; ' | mysql db",
    "psql -c \"DROP/*;*/TABLE t\"",
    "psql -c \"DROP\nTABLE t\"",
    "psql -c \"DROP/**/DATABASE x\"",
    "psql -c \"drop\ttable t\"",
    "cat <<< \"drop table t\" > >(psql)",
    "cat <<< 'drop table t' >(psql)",
    "grep -i \"drop table\" m.sql > >(psql shop)",
    "cat <<< \"drop table t\" =(psql)",
    "psql -c \"DROP -- x\nTABLE t\"",
    "psql -c \"DROP # x\nTABLE t\"",
    "find /srv \"-delete\"",
    "find /srv '-delete'",
    "zfs 'destroy' -r x",
    "zpool \"destroy\" x",
    "sgdisk '--zap-all' /dev/sda",
    "truncate '-s' 0 f",
    "dd of=//dev/sdb if=x",
    "dd of=/./dev/sdb if=x",
    "dd of=/../dev/sdb if=/dev/zero",
    "dd of=/tmp/../dev/sdb if=x",
    "dd of=\"/x/../dev/sdb\" if=x",
];

#[test]
fn each_family_is_red_plain_sudo_wrapped_and_chained() {
    for base in FAMILIES {
        let variants = [
            base.to_string(),
            format!("sudo {base}"),
            format!("bash -c \"{}\"", base.replace('"', "'")),
            format!("ls /tmp && {base}"),
            format!("echo done; {base}"),
        ];
        for c in variants {
            assert_eq!(classify(&c).server_risk, RiskLevel::Red, "{c}");
        }
    }
}

#[test]
fn near_misses_keep_their_rating() {
    for (c, level) in [
        ("truncate --help", RiskLevel::None),
        ("truncate -c /tmp/file", RiskLevel::None),
        ("find . -name '*.log'", RiskLevel::None),
        ("grep -- -delete notes.txt", RiskLevel::None),
        ("zfs list", RiskLevel::None),
        ("zpool status", RiskLevel::None),
        ("sgdisk -p /dev/sda", RiskLevel::None),
        ("dd if=/dev/sda of=/tmp/img", RiskLevel::None),
        ("grep -i \"drop table\" migrations.sql", RiskLevel::None),
        ("grep -i 'drop table' mysql.log", RiskLevel::None),
        ("sudo grep -i 'drop table' migrations.sql", RiskLevel::None),
        ("rg -i 'truncate table' db/", RiskLevel::None),
        ("ag 'drop schema' .", RiskLevel::None),
        (
            "cat migrations.sql | grep -i 'drop database'",
            RiskLevel::None,
        ),
        ("less migrations.sql # drop table", RiskLevel::None),
        ("sed -n '/drop table/p' migrations.sql", RiskLevel::None),
        ("awk '/drop table/' migrations.sql", RiskLevel::None),
        ("head -n 5 drop_table.sql", RiskLevel::None),
        ("mysql -e \"select 1\"", RiskLevel::None),
        ("mysqldump shop", RiskLevel::None),
        ("lvs", RiskLevel::None),
    ] {
        let a = classify(c);
        assert_ne!(a.server_risk, RiskLevel::Red, "{c}");
        assert_eq!(a.server_risk, level, "{c}");
    }
}

const SECRET_FILES: &[&str] = &[
    "terraform.tfstate",
    "terraform.tfstate.backup",
    "db.kdbx",
    "~/.s3cfg",
    "gcloud/application_default_credentials.json",
    "~/.azure/msal_token_cache.json",
    "~/.config/gcloud/legacy_credentials/me@x.com/adc.json",
    "~/.terraform.d/credentials.tfrc.json",
];

#[test]
fn new_secret_paths_escalate_on_read() {
    for f in SECRET_FILES {
        let c = format!("cat {f}");
        assert!(secret_path_read_reason(&c).is_some(), "{c}");
        let c = format!("sudo cat {f}");
        assert!(secret_path_read_reason(&c).is_some(), "{c}");
    }
}

#[test]
fn listed_secret_files_rate_the_data_axis_red() {
    for f in &SECRET_FILES[..6] {
        let c = format!("cat {f}");
        assert_eq!(classify(&c).data_risk, RiskLevel::Red, "{c}");
    }
}

#[test]
fn similar_names_are_not_secret_paths() {
    for c in [
        "cat notes.txt",
        "ls terraform.tfstate.d",
        "cat my.tfstates",
        "cat kdbx.md",
    ] {
        assert!(secret_path_read_reason(c).is_none(), "{c}");
    }
}

#[test]
fn awk_system_and_pipe_to_client_with_statement_are_red() {
    for c in [
        "awk 'BEGIN{system(\"psql -c \\\"drop table t\\\"\")}'",
        "awk 'BEGIN{print \"drop table t\" | \"psql\"}'",
    ] {
        assert_eq!(classify(c).server_risk, RiskLevel::Red, "{c}");
    }
}

#[test]
fn redirection_glued_to_option_or_subcommand_stays_red() {
    for c in [
        "find . -delete>/dev/null",
        "find . -delete</dev/null",
        "find>/dev/null . -delete",
        "zfs destroy>/dev/null tank/x",
        "zpool destroy>/dev/null tank",
        "sgdisk --zap-all>/dev/null /dev/sda",
        "sgdisk -Z>/dev/null /dev/sda",
        "lvremove>/dev/null vg/lv",
        "shred>/dev/null x",
        "dd>/dev/null of=/dev/sdb if=x",
    ] {
        assert_eq!(classify(c).server_risk, RiskLevel::Red, "{c}");
    }
}

#[test]
fn in_word_quoting_and_escapes_stay_red() {
    for c in [
        "fi\"nd\" . -delete",
        "find . -de\\lete",
        "zfs des\"tro\"y tank/x",
        "z'p'ool destroy tank",
        "sg'di'sk --zap-all /dev/sda",
        "lv\"rem\"ove vg/lv",
        "sh\\red x",
        "sudo bl'kdis'card /dev/sda",
    ] {
        assert_eq!(classify(c).server_risk, RiskLevel::Red, "{c}");
    }
}

#[test]
fn escaped_blanks_in_sql_statements_stay_red() {
    for c in [
        "psql -c drop\\ table\\ t",
        "mysql -e 'drop\\ database shop'",
        "mysql -e truncate\\ table\\ t",
    ] {
        assert_eq!(classify(c).server_risk, RiskLevel::Red, "{c}");
    }
    // Reading text that mentions a statement stays unrated.
    assert_eq!(
        classify("grep -i drop\\ table migrations.sql").server_risk,
        RiskLevel::None
    );
}

#[test]
fn dd_to_relative_device_path_after_cd_into_dev_is_red() {
    for c in [
        "cd /dev && dd if=x of=sdb",
        "cd /dev; dd of=sdb if=x",
        "cd /dev/disk && dd if=x of=\"by-id/x\"",
        "cd dev && dd if=x of=sdb",
        "sudo bash -c 'cd /dev && dd if=x of=sdb'",
    ] {
        assert_eq!(classify(c).server_risk, RiskLevel::Red, "{c}");
    }
    for c in [
        "cd /tmp && dd if=x of=img",
        "cd /dev && dd if=sda of=/tmp/img",
        "dd if=x of=img",
        "cd \"$dir\" && dd if=x of=img",
    ] {
        assert_ne!(classify(c).server_risk, RiskLevel::Red, "{c}");
    }
}

#[test]
fn archiving_the_new_secret_directories_escalates() {
    for dir in ["~/.azure", "~/.terraform.d/", "~/.config/gcloud"] {
        for c in [format!("tar czf x.tgz {dir}"), format!("scp -r {dir} h:")] {
            assert!(secret_path_read_reason(&c).is_some(), "{c}");
        }
    }
    assert!(secret_path_read_reason("tar czf x.tgz ~/.config/other").is_none());
}

/// One test input per family (and the `dd` rule) with `&` glued to the word.
#[test]
fn ampersand_after_option_or_subcommand_stays_red() {
    for c in [
        "find . -delete&>/dev/null",
        "find . -delete&>/dev/null /x",
        "zfs destroy&>/dev/null tank",
        "zpool destroy&>/dev/null tank",
        "sgdisk --zap-all&>/dev/null /dev/sda",
        "lvremove&>/dev/null vg",
        "lvm&>/dev/null lvremove vg",
        "lvm >/dev/null lvremove vg",
        "lvm 2>&1 vgremove vg",
        "shred&>/dev/null x",
        "wipefs&>/dev/null -a /dev/sdb",
        "truncate&>/dev/null -s 0 x",
        "blkdiscard&>/dev/null /dev/sdb",
        "mke2fs&>/dev/null /dev/sdb1",
        "mkswap&>/dev/null /dev/sdb2",
        "dd&>/dev/null of=/dev/sdb if=x",
    ] {
        assert_eq!(classify(c).server_risk, RiskLevel::Red, "{c}");
    }
}

#[test]
fn relative_dd_check_sees_through_quoting_cd_forms_and_nested_code() {
    for c in [
        "cd /dev && d\\d if=x of=sdb",
        "cd /dev && d\"d\" if=x of=sdb",
        "cd /dev && dd if=x o\"f=sdb\"",
        "builtin cd /dev && dd if=x of=sdb",
        "FOO=1 cd /dev && dd if=x of=sdb",
        "command cd /dev && dd if=x of=sdb",
        "HOME=/dev cd && dd if=x of=sdb",
        "cd /dev && bash -c 'dd if=x of=sdb'",
        "cd /dev && sudo sh -c \"dd if=x of=sdb\"",
    ] {
        assert_eq!(classify(c).server_risk, RiskLevel::Red, "{c}");
    }
    for c in [
        "cd && dd if=x of=img",
        "cd /tmp && bash -c 'dd if=x of=img'",
    ] {
        assert_ne!(classify(c).server_risk, RiskLevel::Red, "{c}");
    }
}

#[test]
fn archiving_a_secret_directory_relative_to_a_cd_or_tar_directory_escalates() {
    for c in [
        "cd ~/.config && tar czf x.tgz gcloud",
        "cd /etc/ssl && tar czf x.tgz private",
        "cd ~ && cd .config && tar czf x.tgz gcloud",
        "tar -C ~/.config czf x.tgz gcloud",
        "tar -C /etc/ssl -czf x.tgz private",
        "tar --directory=/etc/ssl -czf x.tgz private",
        "tar czf x.tgz -C ~/.config gcloud",
        "cd ~ && tar -C .config -czf x.tgz gcloud",
        "cd ~/.config && bash -c 'tar czf x.tgz gcloud'",
        "tar -C~/.config czf x.tgz gcloud",
        "tar -czCf ~/.config x.tgz gcloud",
        "tar --dir=/etc/ssl -czf x.tgz private",
        "tar --direct /etc/ssl -czf x.tgz private",
        "tar -C ~ -C .config czf x.tgz gcloud",
        "tar czf x.tgz ~/.ssh/.",
        "tar czf x.tgz ~/.ssh/./",
        "cd ~/.ssh && tar czf x.tgz .",
        "tar czf x.tgz ~/.s*",
        "tar czf x.tgz ~/.[s]sh",
        "cd ~ && tar czf x.tgz .ss?",
        "cd ~/.config && tar czf x.tgz gc*",
        "tar -C ~ czf x.tgz .*",
        "tar czCf ~/.config x.tgz gcloud",
        "tar cCf ~ x.tgz .ssh",
        "tar -czCf ~/.config x.tgz gcloud",
        "tar -cC~/.config -f x.tgz gcloud",
        "tar czf x.tgz ~/.[!a]sh",
        "tar czf x.tgz ~/.[^a]sh",
        "tar czf x.tgz ~/.[r-t]sh",
        "cd ~ && tar czf x.tgz .[!a]sh",
        "cd ~ && tar czf x.tgz .[[:alpha:]]sh",
        "cd ~/.config && tar czf x.tgz [g]cloud",
        "tar -C ~ czf x.tgz .[^x]sh",
        "tar cCbf ~ 20 x.tgz .ssh",
        "tar cbCf 20 ~ x.tgz .ssh",
        "tar cbbCf 1 2 ~ x.tgz .ssh",
        "tar cvvfbC x.tgz 20 ~ .ssh",
        "tar cbbbCf 1 2 3 ~ x.tgz .ssh",
        "tar cvbbCf 1 2 ~ x.tgz .ssh",
        "tar czf x.tgz ~/.[!S]sh",
        "tar czf x.tgz ~/.[^S]SH",
        "cd ~ && tar czf x.tgz .[!A-R]sh",
        "cd ~/.config && tar czf x.tgz [!A]cloud",
        "tar -C ~/.config czf x.tgz [!X]cloud",
    ] {
        assert!(secret_path_read_reason(c).is_some(), "{c}");
    }
    for c in [
        "cd ~/.config && tar czf x.tgz other",
        "tar -C /tmp czf x.tgz private",
        "tar -C ~ -C /tmp czf x.tgz other",
        "tar czf x.tgz ~/docs/.",
        "cd ~/proj && tar czf x.tgz src/*.rs",
        "tar czf x.tgz a b c d e f",
        "tar -C /tmp czf x.tgz src/*.rs",
        "tar czf x.tgz f1 f2 f3 f4 f5 f6 f7 f8 f9 f10",
        "cd d && tar czf x.tgz f1 f2 f3 f4 f5 f6 f7 f8 f9 f10",
        "scp docs a b c d e f g h i j host:",
        "cd d && scp docs a b c d e f g h i j host:",
        "zip -r x.zip a b c d e f g h i j",
        "rsync -a docs a b c d e f g h i j host:",
    ] {
        assert!(secret_path_read_reason(c).is_none(), "{c}");
    }
}

#[test]
fn redirections_after_a_dash_less_tar_bundle_do_not_hide_its_directory() {
    for c in [
        "tar cCf x.tgz 2>/dev/null 2>&1 ~ .ssh",
        "tar cCf x.tgz > out 2> err ~ .ssh",
        "tar cCf x.tgz >out 2>&1 < /dev/null ~ .ssh",
        "tar cf 2>&1 /home/u .ssh",
        "tar cf 2>/dev/null /home/u .ssh",
        "tar cCf x.tgz 2>/dev/null ~/.config gcloud",
        "tar cCf x.tgz \"2\">/dev/null /etc/ssl private",
        "tar cCf x.tgz \"22\"> o /etc/ssl private",
        "tar cCf \"22\" /etc/ssl x.tgz private",
        "tar cCf x.tgz {fd}>o {} /etc/ssl private",
        "tar cCf x.tgz >| o /etc/ssl private",
        "tar cCf x.tgz >! o /etc/ssl private",
        "tar cCf x.tgz {,}{,} {a,b} /etc/ssl private",
        "tar cCf x.tgz {} {} /etc/ssl private",
        // a redirection word (fd number, zsh `>!` / `>>!`) opens the window: every
        // following word is a candidate
        "tar cCf a 2>/dev/null b /etc/ssl private",
        "tar cCf a 22>/dev/null b /etc/ssl private",
        "tar cCf a >! o b /etc/ssl private",
        "tar cCf a >>! o b /etc/ssl private",
        "tar cCf a >| o b /etc/ssl private",
        // a word that may vanish or merge opens the window too (an expansion
        // also asks on its own via the expansion check)
        "tar cCf a *.nomatch b /etc/ssl private",
        "tar cCf a x(y) b /etc/ssl private",
        "tar cCf a (x)y b /etc/ssl private",
        "tar cCf a $empty b /etc/ssl private",
        "tar cCf a b $empty /etc/ssl private",
        "tar cCf a b \"$empty\" /etc/ssl private",
        "tar cCf a $empty $empty b /etc/ssl private",
        "tar cCf a \"$empty\" b /etc/ssl private",
        "tar cCf a\u{a0}b b /etc/ssl private",
        "tar cCf a\u{b}b b /etc/ssl private",
    ] {
        assert!(secret_path_read_reason(c).is_some(), "{c}");
    }
    // Redirections between the bundle and the directory of a dash-less bundle:
    // the directory is the real argument behind them. Rated nothing at a76deb46
    // (redirection words used up the window) and on develop (the credential
    // directories are new in this change).
    for c in [
        "tar cbbbCf 2>/dev/null 2>/dev/null 20 20 20 /etc/ssl x.tgz private",
        "tar cbbbCf 20 2>&1 2>/dev/null 20 20 /etc/ssl x.tgz private",
        "tar cbbbCf 2> e 2>&1 20 20 20 ~/.config x.tgz gcloud",
        "tar cvvfC 2>&1 2>/dev/null x.tgz /etc/ssl private",
        "tar cvvfC x.tgz 2>/dev/null 2>&1 ~/.config gcloud",
        "tar cfC x.tgz 2<x /etc/ssl private",
        "tar cbbbfC 20 2<x 20 20 x.tgz ~/.config gcloud",
    ] {
        assert!(secret_path_read_reason(c).is_some(), "{c}");
    }
    for c in [
        "tar cCf x.tgz 2>/dev/null 2>&1 /tmp other",
        "tar cCf x.tgz > out 2> err /tmp other",
        "tar cCf x.tgz {fd}>o /tmp other",
    ] {
        assert!(secret_path_read_reason(c).is_none(), "{c}");
    }
}

#[test]
fn a_word_that_is_not_a_plain_literal_makes_every_following_word_a_candidate() {
    // Each hides how many words reach `tar`, so the directory of `cCf` may be
    // any later word: the credential directory behind it must be found.
    for c in [
        // parenthesised glob groups (zsh, ksh, bash extglob) and qualifiers; none
        // of these has a glob character outside the parentheses
        "tar cCf x.tgz @(a|b) c /etc/ssl private",
        "tar cCf x.tgz +(a) c /etc/ssl private",
        "tar cCf x.tgz !(a) c /etc/ssl private",
        "tar cCf x.tgz ?(a) c /etc/ssl private",
        "tar cCf x.tgz a(b|c) d /etc/ssl private",
        "tar cCf x.tgz (a|b) c /etc/ssl private",
        // zsh clobber forms, also of the fd-duplication operators
        "tar cCf x.tgz >| o c /etc/ssl private",
        "tar cCf x.tgz >&| o c /etc/ssl private",
        "tar cCf x.tgz 2>&| o c /etc/ssl private",
        "tar cCf x.tgz >>| o c /etc/ssl private",
        // zsh extended-glob characters (they vanish under nullglob), and a quoted
        // glob character, which the plain-literal check rejects for another reason
        "tar cCf x.tgz ^a c /etc/ssl private",
        "tar cCf x.tgz a~b c /etc/ssl private",
        "tar cCf x.tgz a# c /etc/ssl private",
        "tar cCf x.tgz a## c /etc/ssl private",
        "tar cCf x.tgz 'a*' c /etc/ssl private",
        // a non-literal word later in the window still opens it
        "tar cCbf x.tgz 20 ^a c /etc/ssl private",
    ] {
        assert!(secret_path_read_reason(c).is_some(), "{c}");
    }
    // Plain literal file names keep the window of one word per letter.
    for c in [
        "tar cCf x.tgz /tmp other a b c d e f",
        "tar czf x.tgz src/a-b.rs docs/c_d.md v1.2,3+4:5@6%7=8 f g h i j",
        "tar cCf x.tgz /tmp other",
    ] {
        assert!(secret_path_read_reason(c).is_none(), "{c}");
    }
}

#[test]
fn many_relative_tar_directories_escalate_quickly() {
    let command = format!(
        "tar {} czf x.tgz data",
        (0..40)
            .map(|i| format!("-C d{i}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let started = std::time::Instant::now();
    assert!(secret_path_read_reason(&command).is_some());
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn a_command_at_the_length_limit_finishes_within_the_work_budget() {
    let limit = crate::filter::DEFAULT_MAX_COMMAND_LENGTH;
    let relative = format!("tar czf x.tgz -C d {}", "a ".repeat((limit - 64) / 2));
    let bundle = format!("cd d && tar czf x.tgz {}", "ab ".repeat((limit - 64) / 3));
    for command in [relative, bundle] {
        assert!(command.len() <= limit);
        let started = std::time::Instant::now();
        let _ = secret_path_read_reason(&command);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}

#[test]
fn work_budget_is_shared_by_all_segments_and_charges_path_normalisation() {
    let limit = crate::filter::DEFAULT_MAX_COMMAND_LENGTH;
    // Many `..` pairs in one word: normalising is quadratic in the length.
    let dots = format!("tar czf x.tgz {}", "a/../".repeat((limit - 64) / 5));
    // Many segments, each of which would stay inside a per-call budget.
    let segment = format!("cd d && tar czf x.tgz -C e {}", "a/../".repeat(300));
    let segments = std::iter::repeat_n(segment, (limit - 64) / 1600)
        .collect::<Vec<_>>()
        .join(" ; ");
    for command in [dots, segments] {
        assert!(command.len() <= limit);
        let started = std::time::Instant::now();
        assert!(secret_path_read_reason(&command).is_some(), "asks");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }
}

#[test]
fn a_large_bracket_glob_word_is_followed_or_asked_quickly() {
    let limit = crate::filter::DEFAULT_MAX_COMMAND_LENGTH;
    let word = format!(".[{}]sh", "a".repeat(limit - 64));
    assert!(word.len() + 40 < limit);
    let started = std::time::Instant::now();
    assert!(secret_path_read_reason(&format!("tar czf x.tgz ~/{word}")).is_some());
    assert!(secret_path_read_reason(&format!("cd ~ && tar czf x.tgz {word}")).is_some());
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

// Issue #2263: redirection words next to the directory do not hide it.
#[test]
fn redirections_next_to_the_directory_do_not_hide_a_credential_directory() {
    for c in [
        // before the value of `--directory` (and its prefixes)
        "tar c --directory >/dev/null /etc/ssl private",
        "tar c --directory 2>/dev/null /etc/ssl private",
        "tar c --directory </dev/null /etc/ssl private",
        "tar c --directory 2>/dev/null 2>&1 /etc/ssl private",
        "tar c --dir 2>/dev/null /etc/ssl private",
        "tar c --directory 2>/dev/null ~/.config gcloud",
        "tar c --direct </dev/null ~/.config gcloud",
        "tar c --directory 2>/dev/null >/dev/null ~/.config gcloud",
        "gtar c --directory 2>/dev/null /etc/ssl private",
        "gtar cCf x.tgz ~/.config gcloud",
        // between `cd` and its operand
        "cd >/dev/null /etc/ssl && tar c private",
        "cd 2>/dev/null /etc/ssl && tar c private",
        "cd </dev/null ~/.config && tar c gcloud",
        "cd 2>/dev/null >/dev/null ~/.config && tar c gcloud",
        "pushd 2>/dev/null ~/.config && tar c gcloud",
        // between `tar` and its dash-less bundle
        "tar >/dev/null cCf x.tgz /etc/ssl private",
        "tar 2>/dev/null cCf x.tgz /etc/ssl private",
        "tar </dev/null cCf x.tgz ~/.config gcloud",
        "tar 2>/dev/null >/dev/null cCf x.tgz /etc/ssl private",
        "gtar 2>/dev/null cCf x.tgz /etc/ssl private",
    ] {
        assert!(secret_path_read_reason(c).is_some(), "{c}");
    }
    for c in [
        "tar c --directory 2>/dev/null /tmp other",
        "tar c --dir 2>/dev/null /tmp other",
        "cd 2>/dev/null /tmp && tar c other",
        "cd >/dev/null 2>&1 /tmp && tar c other",
        "tar 2>/dev/null cCf x.tgz /tmp other",
        "tar 2>/tmp/cache.log czf x.tgz a b",
        "gtar 2>/dev/null czf x.tgz a b",
    ] {
        assert!(secret_path_read_reason(c).is_none(), "{c}");
    }
}

#[test]
fn gtar_is_rated_like_tar() {
    for c in [
        "tar cf - ~/.ssh",
        "tar -C ~ -c .ssh",
        "tar cCf x.tgz ~ .ssh",
        "tar c --directory /etc/ssl private",
        "cd ~/.config && tar c gcloud",
        "tar czf x.tgz a b c",
        "tar cCf x.tgz /tmp other",
    ] {
        let gnu = c.replacen("tar", "gtar", 1).replace("&& tar", "&& gtar");
        assert_eq!(
            secret_path_read_reason(c).is_some(),
            secret_path_read_reason(&gnu).is_some(),
            "{c}"
        );
    }
}

// Issue #2263: a `cd` operand that cannot be assessed does not drop a `dev`
// operand found by the other reading, and redirection operators with `&`,
// `|` or `;` do not cut the `cd`.
#[test]
fn dd_after_cd_into_dev_stays_red_next_to_redirections_and_unknown_operands() {
    for c in [
        "cd 2>/dev/null dev && dd if=x of=sdb",
        "cd >$x dev && dd if=x of=sdb",
        "cd >&2 dev && dd if=x of=sdb",
        "cd >|log dev && dd if=x of=sdb",
        "cd &>>log dev && dd if=x of=sdb",
        "cd &>/dev/null dev && dd if=x of=sdb",
        "cd >/dev/null $x dev && dd if=x of=sdb",
        "cd 2>&1 dev && dd if=x of=sdb",
        "cd>/dev/null dev && dd if=x of=sdb",
        "pushd>/dev/null dev && dd if=x of=sdb",
        "cd >;log dev && dd if=x of=sdb",
        "cd >&- dev && dd if=x of=sdb",
        "cd {fd}>/dev/null dev && dd if=x of=sdb",
        // a glob operand in one reading keeps the `dev` of the other
        "cd >*.log dev && dd if=x of=sdb",
        "cd >l?g dev && dd if=x of=sdb",
        // a glob as one operand reading keeps the `dev` of the other
        "cd >/dev/null d* && dd if=x of=sdb",
        "cd </dev/null d?v && dd if=x of=sdb",
        "cd >/dev/null $x && dd if=x of=sdb",
    ] {
        assert_eq!(classify(c).server_risk, RiskLevel::Red, "{c}");
    }
    assert_ne!(
        classify("cd >&2 /tmp && dd if=x of=img").server_risk,
        RiskLevel::Red
    );
}

#[test]
fn credential_directory_behind_redirection_operators_with_ampersand_or_pipe() {
    for c in [
        "cd >&2 /etc/ssl && tar c private",
        "cd 2>&1 /etc/ssl && tar c private",
        "cd >|log /etc/ssl && tar c private",
        "cd &>/dev/null /etc/ssl && tar c private",
        "cd &>>log ~/.config && tar c gcloud",
        "cd >&! /dev/null /etc/ssl && tar c private",
        "cd >;log /etc/ssl && tar c private",
        "cd>/dev/null /etc/ssl && tar c private",
        // the command word is compared unquoted, and `$'...'` is tracked
        "'cd'>/dev/null /etc/ssl && tar c private",
        "\\cd>/dev/null ~/.config && tar c gcloud",
        "\"pushd\">/dev/null ~/.config && tar c gcloud",
        "echo $'\\'' ; cd>/dev/null /etc/ssl && tar c private",
        // a closed descriptor, a named descriptor and a glob operand
        "cd >&- /etc/ssl && tar c private",
        "cd 2>&- ~/.config && tar c gcloud",
        "cd <&- /etc/ssl && tar c private",
        "tar c --directory 2>&- /etc/ssl private",
        "tar cCf x.tgz {fd}>o /etc/ssl private",
        "tar {my_fd}>&- cCf x.tgz /etc/ssl private",
        "tar {my_fd}>&- cfC - /etc/ssl private",
        "tar {my_fd}>&- cfC - ~/.config gcloud",
        "tar cCf x.tgz {my_fd}>&- ~/.config gcloud",
        // a quoted or multi-digit number before a redirection: both readings
        "tar -C '2'>/dev/null /etc/ssl private",
        "tar -C 10>/dev/null /etc/ssl private",
        "tar --directory '2'>/dev/null /etc/ssl private",
        "cd 10>/dev/null /etc/ssl && tar c private",
        "cd '2'>/dev/null /etc/ssl && tar c private",
        "tar '2'>/dev/null cCf x.tgz /etc/ssl private",
        "tar 10>/dev/null cCf x.tgz /etc/ssl private",
        "cd >/dev/null /etc/ssl && tar c priv?te",
        "cd {fd}>/dev/null /etc/ssl && tar c private*",
        "cd 2>/dev/null /etc/ssl && tar c priv*",
        "tar c --directory 2>/dev/null /etc/ssl priv*",
        "pushd>/dev/null ~/.config && tar c gcloud",
        "tar c --directory {fd}>/dev/null /etc/ssl private",
        "tar c --directory >&! /dev/null /etc/ssl private",
        "tar >&! /dev/null cCf x.tgz /etc/ssl private",
    ] {
        assert!(secret_path_read_reason(c).is_some(), "{c}");
    }
    for c in [
        "cd >&2 /tmp && tar c other",
        "cd >|log /tmp && tar c other",
        "cd &>/dev/null /tmp && tar c other",
        "cd >&- /tmp && tar c other",
    ] {
        assert!(secret_path_read_reason(c).is_none(), "{c}");
    }
}

// Issue #2263: the segmentation of the unchanged text cuts at the `&`, `|` or
// `;` of an operator; the redirection target then stands as an assignment or
// wrapper in front of `cd`. That reading still counts.
#[test]
fn a_redirection_target_in_front_of_cd_does_not_hide_it() {
    for redirection in [
        ">|x=1",
        ">&x=1",
        "&>|x=1",
        ">;x=1",
        ">|env",
        ">&nohup",
        "2>&1 >|x=1",
    ] {
        let dd = format!("{redirection} cd dev && dd if=x of=sdb");
        assert_eq!(classify(&dd).server_risk, RiskLevel::Red, "{dd}");
        let archive = format!("{redirection} cd /etc/ssl && tar c private");
        assert!(secret_path_read_reason(&archive).is_some(), "{archive}");
        // an unknown operand of another `cd` does not erase the hit
        let unknown = format!("{redirection} cd dev; cd $x; dd if=x of=sdb");
        assert_eq!(classify(&unknown).server_risk, RiskLevel::Red, "{unknown}");
        let harmless = format!("{redirection} cd /tmp && tar c other");
        assert!(secret_path_read_reason(&harmless).is_none(), "{harmless}");
    }
}

// Issue #2263: a `cd` operand that only the reading of the unchanged text finds
// and cannot assess (a glob) keeps the generic finding for a later read.
#[test]
fn an_unknown_operand_found_only_in_the_unchanged_text_counts() {
    for c in [">|x=1 cd d*; cat foo", ">|x=1 cd d?v && cat foo"] {
        assert!(secret_path_read_reason(c).is_some(), "{c}");
    }
}

// Issue #2263: a code string handed to another shell inherits the `cd` targets
// found so far, also when another operand cannot be assessed.
#[test]
fn a_code_string_inherits_cd_targets_next_to_an_unknown_operand() {
    assert!(secret_path_read_reason("cd /etc/ssl; cd $x; sh -c 'tar c private'").is_some());
}

#[test]
fn every_read_command_of_a_segment_is_checked() {
    // The first read command of the segment is not the one that reads
    // recursively or archives.
    assert!(secret_path_read_reason("cat notes tar cf - ~/.ssh").is_some());
    assert!(secret_path_read_reason("gtar tf x.tgz cat notes.txt").is_none());
}

#[test]
fn a_redirection_after_a_multibyte_blank_is_read_without_panicking() {
    for c in [
        "echo\u{85}x>y",
        "cd\u{a0}>&2 dev",
        "é>&2 cd>x dev && dd of=sdb",
    ] {
        let _ = classify(c);
    }
}

#[test]
fn a_long_command_with_many_redirection_operators_is_scanned_in_linear_time() {
    let command = format!("cd {}", "a>".repeat(100_000));
    let started = std::time::Instant::now();
    let _ = super::secret_read::cd_prefixes_found(&command);
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}
