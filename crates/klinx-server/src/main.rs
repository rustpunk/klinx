//! The initial authoring host requires Linux directory capabilities.
//! Keep other platforms available for desktop regression builds.

#[cfg(target_os = "linux")]
mod comparison;
#[cfg(target_os = "linux")]
mod compile;
#[cfg(target_os = "linux")]
mod crypto;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod service;
#[cfg(target_os = "linux")]
mod storage;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    if let Err(problem) = crypto::ready() {
        eprintln!("The workspace server cannot start: {problem}.");
        return std::process::ExitCode::FAILURE;
    }
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(std::ffi::OsStr::new("compare-json")) {
        return match comparison::run(&args.collect::<Vec<_>>()) {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("compare-json failed: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    linux::run()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("The workspace server requires Linux.");
    std::process::ExitCode::FAILURE
}
