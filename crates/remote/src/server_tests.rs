//! Parser tests. `testdata/metrics-*.txt` and `testdata/ps-*.txt` are the
//! verbatim output of `metrics_script()` / `processes_script()` captured on
//! real Linux systems (Debian 12 container, Alpine 3.20/BusyBox container,
//! and the Docker Desktop WSL2 VM host namespace with procps `ps`).

use super::*;

const DEBIAN: &str = include_str!("testdata/metrics-debian.txt");
const ALPINE: &str = include_str!("testdata/metrics-alpine.txt");
const VMHOST: &str = include_str!("testdata/metrics-vmhost.txt");
const PS_VMHOST: &str = include_str!("testdata/ps-vmhost.txt");
const PS_BUSYBOX: &str = include_str!("testdata/ps-busybox.txt");

const KIB: u64 = 1024;

#[test]
fn sections_split_and_ignore_preamble() {
    let s = sections("motd junk\n@@a\nx\ny\n@@b\n@@c\nz\n");
    assert_eq!(s["a"], "x\ny\n");
    assert_eq!(s["b"], "");
    assert_eq!(s["c"], "z\n");
    assert!(!s.contains_key("motd junk"));
}

#[test]
fn platform_detection() {
    let s = sections("@@notlinux\nDarwin 23.1.0\n");
    assert!(check_platform("", "", &s).unwrap_err().contains("Darwin 23.1.0"));
    let s = sections("");
    let e = check_platform("", "'sh' is not recognized as an internal or external command,", &s).unwrap_err();
    assert!(e.contains("not recognized"));
    assert!(check_platform("@@x\n", "", &sections("@@x\n")).is_ok());
}

#[test]
fn metrics_debian_double_sample() {
    let secs = sections(DEBIAN);
    let (m, cur) = build_metrics(&secs, None, 42).unwrap();
    // cpu: Δtotal 814, Δidle(+iowait) 757 → 7.0 %
    assert_eq!(m.cpu_percent, 7.0);
    assert_eq!(m.cpu_cores, 16);
    assert_eq!(m.load, [5.29, 3.31, 1.68]);
    assert_eq!(m.mem_total_bytes, 16334484 * KIB);
    assert_eq!(m.mem_used_bytes, (16334484 - 14740224) * KIB);
    assert_eq!(m.swap_total_bytes, 4194304 * KIB);
    assert_eq!(m.swap_used_bytes, 0);
    assert_eq!(m.uptime_secs, 13529);
    assert_eq!((m.net_rx_rate, m.net_tx_rate), (0.0, 0.0)); // eth0 idle, lo ignored
    assert_eq!(m.process_count, 1);
    assert_eq!(m.ts, 42);
    // container: only the overlay root counts (/etc/hosts bind mount, tmpfs, shm dropped)
    assert_eq!(m.disks, vec![DiskUsage { mount: "/".into(), fs: "overlay".into(), total_bytes: 1081101176832, used_bytes: 45741289472 }]);
    assert_eq!(cur.uptime, 13529.15);
}

#[test]
fn metrics_alpine_busybox() {
    let secs = sections(ALPINE);
    let (m, _) = build_metrics(&secs, None, 0).unwrap();
    assert_eq!(m.cpu_cores, 16);
    assert!(m.cpu_percent >= 0.0 && m.cpu_percent <= 100.0);
    assert!(m.mem_total_bytes > 0 && m.mem_used_bytes < m.mem_total_bytes);
    assert_eq!(m.disks.len(), 1);
    assert_eq!(m.disks[0].mount, "/");
    assert!(m.process_count >= 1);
}

#[test]
fn metrics_vm_host_single_sample_and_previous() {
    let secs = sections(VMHOST);
    assert!(!secs.contains_key("stat0"));
    // no baseline → average since boot: busy 463799 / total 21627854
    let (m, cur) = build_metrics(&secs, None, 0).unwrap();
    assert_eq!(m.cpu_percent, 2.1);
    assert_eq!(m.cpu_cores, 16);
    assert_eq!(m.mem_used_bytes, (16334484 - 14604524) * KIB);
    assert_eq!(m.load, [4.94, 3.27, 1.68]);
    assert_eq!(m.process_count, 50);
    assert_eq!((m.net_rx_rate, m.net_tx_rate), (0.0, 0.0));

    // with a previous sample 10 s earlier: deltas from it
    let prev = Sample {
        uptime: cur.uptime - 10.0,
        cpu: CpuTimes { total: cur.cpu.total - 1000, idle: cur.cpu.idle - 900 },
        rx: cur.rx - 10_000,
        tx: cur.tx - 5_000,
    };
    let (m2, _) = build_metrics(&secs, Some(prev), 0).unwrap();
    assert_eq!(m2.cpu_percent, 10.0);
    assert_eq!(m2.net_rx_rate, 1000.0);
    assert_eq!(m2.net_tx_rate, 500.0);
    // a previous sample from before a reboot (larger uptime) is ignored
    let stale = Sample { uptime: cur.uptime + 100.0, ..prev };
    let (m3, _) = build_metrics(&secs, Some(stale), 0).unwrap();
    assert_eq!(m3.cpu_percent, 2.1);
}

#[test]
fn vm_host_disks_are_real_filesystems_only() {
    let secs = sections(VMHOST);
    let (m, _) = build_metrics(&secs, None, 0).unwrap();
    let mounts: Vec<(&str, &str)> = m.disks.iter().map(|d| (d.mount.as_str(), d.fs.as_str())).collect();
    assert_eq!(
        mounts,
        vec![
            ("/", "overlay"),
            ("/mnt/docker-desktop-disk", "ext4"),
            ("/mnt/host/c", "9p"),
            ("/mnt/host/d", "9p"),
            ("/parent-distro", "ext4"),
            ("/usr/lib/wsl/drivers", "9p"),
        ]
    );
    let c = m.disks.iter().find(|d| d.mount == "/mnt/host/c").unwrap();
    assert_eq!(c.total_bytes, 380538712064);
    assert!(c.used_bytes > 0 && c.used_bytes < c.total_bytes);
}

#[test]
fn df_block_sizes_spaces_and_dedupe() {
    let mounts = parse_mounts("/dev/sda1 / ext4\n/dev/sdb1 /mnt/my\\040disk xfs\n/dev/sda1 /var/lib/docker ext4\ntmpfs /tmp tmpfs\n");
    assert_eq!(mounts["/mnt/my disk"], "xfs");
    let df = "Filesystem     1024-blocks     Used Available Capacity Mounted on\n\
              /dev/sda1         1000      400       600      40% /\n\
              /dev/sdb1         2000     1000      1000      50% /mnt/my disk\n\
              /dev/sda1         1000      400       600      40% /var/lib/docker\n\
              tmpfs              100        0       100       0% /tmp\n\
              /dev/sdc1            0        0         0       -  /broken\n";
    let d = parse_df(df, &mounts);
    assert_eq!(
        d,
        vec![
            DiskUsage { mount: "/".into(), fs: "ext4".into(), total_bytes: 1000 * 1024, used_bytes: 400 * 1024 },
            DiskUsage { mount: "/mnt/my disk".into(), fs: "xfs".into(), total_bytes: 2000 * 1024, used_bytes: 1000 * 1024 },
        ]
    );
    assert_eq!(df_block_size("Filesystem 1K-blocks Used"), 1024);
    assert_eq!(df_block_size("Filesystem 1B-blocks Used"), 1);
    assert_eq!(df_block_size("Filesystem 512-blocks Used"), 512);
}

#[test]
fn cpu_and_meminfo_edge_cases() {
    assert_eq!(cpu_percent(CpuTimes { total: 100, idle: 50 }, CpuTimes { total: 100, idle: 50 }), 0.0);
    assert_eq!(cpu_percent(CpuTimes { total: 200, idle: 50 }, CpuTimes { total: 100, idle: 50 }), 0.0); // counter reset
    assert_eq!(cpu_percent(CpuTimes { total: 0, idle: 0 }, CpuTimes { total: 100, idle: 0 }), 100.0);
    // kernels without MemAvailable (< 3.14)
    let m = parse_meminfo("MemTotal: 1000 kB\nMemFree: 100 kB\nBuffers: 50 kB\nCached: 250 kB\nSReclaimable: 100 kB\n");
    assert_eq!(memory(&m), (1000 * KIB, 500 * KIB, 0, 0));
    let (rx, tx) = parse_net_dev("    lo: 99 1 0 0 0 0 0 0 99 1 0 0 0 0 0 0\n  eth0:1234 5 0 0 0 0 0 0 4321 5 0 0 0 0 0 0\n wg0: 10 1 0 0 0 0 0 0 20 1 0 0 0 0 0 0\n");
    assert_eq!((rx, tx), (1244, 4341));
}

#[test]
fn ps_output_from_procps() {
    let secs = sections(PS_VMHOST);
    let p = parse_ps(&secs["ps"]);
    assert!(!p.is_empty() && p.len() <= MAX_PROCESSES);
    // our own `ps` is dropped; header skipped
    assert!(p.iter().all(|x| !x.command.starts_with("ps -eww")));
    let first = &p[0];
    assert_eq!(first.pid, 74679);
    assert_eq!(first.user, "root");
    assert_eq!(first.cpu_percent, 463.0);
    assert_eq!(first.mem_percent, 2.2);
    assert_eq!(first.rss_bytes, 367072 * KIB);
    assert_eq!(first.command, "next-build (v16.4.6)");
    // long argv kept intact, inner spaces preserved
    let tsc = p.iter().find(|x| x.pid == 75411).unwrap();
    assert!(tsc.command.starts_with("/usr/local/bin/node /app/node_modules/.pnpm/typescript@5.9.3/"));
    assert!(tsc.command.ends_with("--noEmit --declarationMap false --emitDeclarationOnly false --tsBuildInfoFile /app/.next/cache/.tsbuildinfo"));
}

#[test]
fn ps_busybox_is_detected() {
    let secs = sections(PS_BUSYBOX);
    assert!(secs.contains_key("nops"));
}

// systemctl/journalctl samples: Ubuntu 24.04 (systemd 255) output format.
const UNITS: &str = "\
apparmor.service                 loaded    active     exited       Load AppArmor profiles
apt-daily.service                loaded    inactive   dead         Daily apt download activities
auditd.service                   not-found inactive   dead         auditd.service
cron.service                     loaded    active     running      Regular background program processing daemon
getty@tty1.service               loaded    active     running      Getty on tty1
mariadb.service                  loaded    active     running      MariaDB 10.11.8 database server
mongod.service                   loaded    failed     failed       MongoDB Database Server
nginx.service                    loaded    active     running      A high performance web server and a reverse proxy server
postgresql.service               loaded    active     exited       PostgreSQL RDBMS
postgresql@16-main.service       loaded    active     running      PostgreSQL Cluster 16-main
redis-server.service             loaded    activating auto-restart Advanced key-value store
snapd.service                    masked    inactive   dead         snapd.service
ssh.service                      loaded    active     running      OpenBSD Secure Shell server
● weird.service                  loaded    failed     failed       Unit shown with a bullet
";

const UNIT_FILES: &str = "\
apparmor.service                             enabled         enabled
apt-daily.service                            static          -
cron.service                                 enabled         enabled
getty@.service                               enabled         enabled
mariadb.service                              enabled         enabled
mongod.service                               disabled        enabled
mysql.service                                alias           -
nginx.service                                enabled         enabled
postgresql.service                           enabled         enabled
postgresql@.service                          indirect        enabled
redis-server.service                         enabled         enabled
snapd.service                                masked          enabled
ssh.service                                  disabled        enabled
";

#[test]
fn systemctl_parsing() {
    let s = parse_services(UNITS, UNIT_FILES);
    let get = |n: &str| s.iter().find(|x| x.name == n).unwrap_or_else(|| panic!("{n} missing"));
    assert!(s.iter().all(|x| x.name != "auditd.service"), "not-found units are dropped");
    let nginx = get("nginx.service");
    assert_eq!(nginx.state, RemoteServiceState::Running);
    assert_eq!(nginx.sub_state, "running");
    assert_eq!(nginx.enabled, Some(true));
    assert_eq!(nginx.description, "A high performance web server and a reverse proxy server");
    assert_eq!(nginx.engine, None);
    let pg = get("postgresql@16-main.service");
    assert_eq!((pg.state, pg.engine, pg.enabled), (RemoteServiceState::Running, Some("postgres"), None)); // template is "indirect"
    assert_eq!(get("postgresql.service").state, RemoteServiceState::Other); // active (exited)
    assert_eq!(get("mariadb.service").engine, Some("mariadb"));
    let mongo = get("mongod.service");
    assert_eq!((mongo.state, mongo.enabled, mongo.engine), (RemoteServiceState::Failed, Some(false), Some("mongodb")));
    let redis = get("redis-server.service");
    assert_eq!((redis.state, redis.sub_state.as_str(), redis.engine), (RemoteServiceState::Other, "auto-restart", Some("redis")));
    assert_eq!(get("apt-daily.service").state, RemoteServiceState::Stopped);
    assert_eq!(get("apt-daily.service").enabled, None); // static
    assert_eq!(get("snapd.service").enabled, Some(false)); // masked
    assert_eq!(get("getty@tty1.service").enabled, Some(true)); // via getty@.service
    assert_eq!(get("weird.service").state, RemoteServiceState::Failed);
    assert_eq!(engine_for("mysql.service"), Some("mysql"));
    assert_eq!(engine_for("mysqld.service"), Some("mysql"));
    assert_eq!(engine_for("redis@6379.service"), Some("redis"));
    // sorted by full unit name
    let names: Vec<&str> = s.iter().map(|x| x.name.as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted);
}

#[test]
fn service_action_script_and_classification() {
    let s = service_action_script("postgresql@16-main.service", "restart");
    assert!(s.contains("unit=postgresql@16-main.service\n"));
    assert!(s.contains("sudo -n systemctl restart -- \"$unit\""));
    let s = service_action_script(r"a\x2db.service", "stop");
    assert!(s.contains(r"unit='a\x2db.service'"));

    assert_eq!(classify_action(Some(0), ""), ActionOutcome::Ok);
    assert_eq!(classify_action(Some(1), "sudo: a password is required\n"), ActionOutcome::NeedsSudo);
    assert_eq!(classify_action(Some(1), "sudo: a terminal is required to read the password; either use the -S option to read from standard input or configure an askpass helper\n"), ActionOutcome::NeedsSudo);
    assert_eq!(
        classify_action(Some(1), "deploy is not in the sudoers file.  This incident will be reported.\n"),
        ActionOutcome::Failed("deploy is not in the sudoers file.  This incident will be reported.".into())
    );
    assert_eq!(
        classify_action(Some(5), "Failed to restart nope.service: Unit nope.service not found.\n"),
        ActionOutcome::Failed("Failed to restart nope.service: Unit nope.service not found.".into())
    );
    assert_eq!(
        classify_action(Some(1), "Job for nginx.service failed because the control process exited with error code.\nSee \"systemctl status nginx.service\" and \"journalctl -xeu nginx.service\" for details.\n"),
        ActionOutcome::Failed("Job for nginx.service failed because the control process exited with error code.".into())
    );
    assert_eq!(classify_action(Some(126), "devflow: sudo is not installed and this user is not root\n"), ActionOutcome::Failed("sudo is not installed and this user is not root".into()));
    // sudo `requiretty` (RHEL/CentOS): only possible from a terminal
    assert_eq!(classify_action(Some(1), "sudo: sorry, you must have a tty to run sudo\n"), ActionOutcome::NeedsSudo);
    assert_eq!(classify_action(None, ""), ActionOutcome::Failed("systemctl exited with code ?".into()));
}

const JOURNAL: &str = r#"{"__CURSOR":"s=5b1c;i=2f8a1;b=6b1e;m=4c2a1b;t=628f1a2b3c4d5;x=9e8d","__REALTIME_TIMESTAMP":"1733050000123456","__MONOTONIC_TIMESTAMP":"5000123456","_BOOT_ID":"6b1e2c","PRIORITY":"6","SYSLOG_IDENTIFIER":"systemd","_SYSTEMD_UNIT":"init.scope","UNIT":"nginx.service","MESSAGE":"Started nginx.service - A high performance web server and a reverse proxy server."}
{"__CURSOR":"s=5b1c;i=2f8a2","__REALTIME_TIMESTAMP":"1733050001000000","__MONOTONIC_TIMESTAMP":"5001000000","_BOOT_ID":"6b1e2c","PRIORITY":"3","SYSLOG_IDENTIFIER":"nginx","_SYSTEMD_UNIT":"nginx.service","MESSAGE":[27,91,51,49,109,101,114,114,27,91,48,109]}
{"__CURSOR":"s=5b1c;i=2f8a3","__REALTIME_TIMESTAMP":"1733050002000000","__MONOTONIC_TIMESTAMP":"5002000000","_BOOT_ID":"6b1e2c","PRIORITY":"4","SYSLOG_IDENTIFIER":"kernel","MESSAGE":null}
not json at all
{"__REALTIME_TIMESTAMP":"1733050003000000","MESSAGE":"no unit, no priority"}
"#;

#[test]
fn journal_json_parsing() {
    let l = parse_journal(JOURNAL);
    assert_eq!(l.len(), 4);
    assert_eq!(l[0].ts, 1733050000123);
    assert_eq!(l[0].unit.as_deref(), Some("nginx.service")); // UNIT (the subject) beats init.scope
    assert_eq!(l[0].priority, Some(6));
    assert!(l[0].text.starts_with("Started nginx.service"));
    assert_eq!(l[1].text, "\u{1b}[31merr\u{1b}[0m"); // byte-array MESSAGE
    assert_eq!(l[1].unit.as_deref(), Some("nginx.service"));
    assert_eq!(l[2].text, "");
    assert_eq!(l[2].unit.as_deref(), Some("kernel"));
    assert_eq!((l[3].unit.clone(), l[3].priority), (None, None));
    assert!(journal_permission_problem(
        "Hint: You are currently not seeing messages from other users and the system.\n      Users in groups 'adm', 'systemd-journal' can see all messages."
    ));
    assert!(journal_permission_problem("No journal files were opened due to insufficient permissions."));
    assert!(!journal_permission_problem(""));
}

#[test]
fn logs_script_quotes_unit() {
    let s = logs_script(Some("nginx.service"), 50);
    assert!(s.contains("journalctl -n 50 --no-pager -o json $F -u nginx.service\n"));
    let s = logs_script(Some(r"x\x2dy.service"), 10);
    assert!(s.contains(r"-u 'x\x2dy.service'"));
    assert!(!logs_script(None, 10).contains(" -u "));
}
