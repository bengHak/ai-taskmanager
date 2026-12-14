//! Count and hold packaged usage scans before invoking the real events helper.
use std::{
    env, fs, io,
    path::PathBuf,
    process::{self, Command},
    thread,
    time::{Duration, Instant},
};

fn main() -> io::Result<()> {
    let dir = PathBuf::from(env::var_os("AITM_TEST_SCAN_GATE").unwrap());
    let scan = (1..)
        .find(
            |n| match fs::File::create_new(dir.join(format!("{n}.started"))) {
                Ok(_) => true,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
                Err(error) => panic!("cannot mark scan start: {error}"),
            },
        )
        .unwrap();
    let release = dir.join(format!("{scan}.release"));
    let deadline = Instant::now() + Duration::from_secs(20);
    while !release.is_file() {
        if Instant::now() >= deadline {
            process::exit(21);
        }
        thread::sleep(Duration::from_millis(10));
    }
    if dir.join(format!("{scan}.fail")).is_file() {
        process::exit(22);
    }
    let mut helper = Command::new(env::var_os("AITM_TEST_REAL_EVENTS").unwrap());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        helper.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    process::exit(helper.status()?.code().unwrap_or(23));
}
