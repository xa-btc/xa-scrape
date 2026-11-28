use std::{
    env, fs,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};
use xa_scrape::{scan, target};
type Result<T> = std::result::Result<T, String>;
fn interactive() -> Result<()> {
    print!("Public X profile or post URL: ");
    io::stdout().flush().map_err(|e| e.to_string())?;
    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .map_err(|e| e.to_string())?;
    let result = scan(input.trim())?;
    let dir = PathBuf::from("scans");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let (name, _) = target(input.trim())?;
    let path = dir.join(format!("{name}-{time}.json"));
    fs::write(&path, result.to_string()).map_err(|e| e.to_string())?;
    println!("Saved {} posts to {}", result["count"], path.display());
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.is_empty() {
        return match interactive() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    if args == ["--help"] {
        println!(
            "xa-scrape [@handle | profile URL | post URL] ...\nOutputs one JSON record per target. With no arguments, prompts and saves in scans/.\nXA_X_MIRROR optionally selects another HTTPS Nitter-compatible RSS server."
        );
        return ExitCode::SUCCESS;
    }
    let mut status = ExitCode::SUCCESS;
    for arg in args {
        match scan(&arg) {
            Ok(data) => println!("{data}"),
            Err(e) => {
                eprintln!("{arg}: {e}");
                status = ExitCode::FAILURE;
            }
        }
    }
    status
}
