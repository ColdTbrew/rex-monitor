// Standalone rex.exe substitute for the native Windows CLI smoke test.
use std::{env, fs, io::Write, process, thread, time::Duration};

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    if args == ["hosts", "list", "--json"] {
        println!(r#"{{"hosts":[{{"host":{{"label":"test-linux"}}}}]}}"#);
        return;
    }
    assert_eq!(args[0], "do");
    let param = |prefix: &str| args.iter().find_map(|s| s.strip_prefix(prefix)).unwrap();
    assert_eq!(param("hosts="), "test-linux");
    assert!(fs::read_to_string(&args[1]).unwrap().contains("rex.every"));
    let probe = fs::read_to_string(param("probe=")).unwrap();
    assert!(probe.contains("/proc/stat") && !probe.contains('\r'));
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(env::var_os("TEST_WORKERS").unwrap())
        .unwrap();
    writeln!(log, "{}", process::id()).unwrap();
    for n in 1..=300 {
        let Ok(ctl) = fs::read_to_string(param("ctl=")) else {
            break;
        };
        if ctl.contains(r#""quit":true"#) {
            break;
        }
        let (busy, idle) = (n * 20, n * 80);
        println!(
            r#"{{"t":"frame","host":"test-linux","block":"p","body":"N {n} \nC {busy} 0 0 {idle}\nI dev linux 4 bash\nM 1000 400 0 0 0 0\nL 2 1 1 1/50\nU {n}.00\nG 0,70,50,100 0\nEND {n}"}}"#
        );
        println!(r#"{{"t":"tick","seq":{n}}}"#);
        thread::sleep(Duration::from_millis(200));
    }
}
