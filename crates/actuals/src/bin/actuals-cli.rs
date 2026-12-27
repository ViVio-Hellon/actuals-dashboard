//! 開発・試験用の入口（窓の無いモードだけ: --browser・--stop・--import-workbook）。配るのは src-tauri の exe（同じ actuals::entry を呼ぶ）。
fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match actuals::entry::parse_command(&argv) {
        Ok(actuals::entry::Cmd::Desktop) => actuals::entry::Cmd::Browser { open_browser: true, port: None },
        Ok(c) => c,
        Err(e) => {
            actuals::control::err_line(&format!("{e}\n\n{}", actuals::entry::USAGE));
            std::process::exit(2);
        }
    };
    let console = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let rc = actuals::entry::run(&cmd, &argv, console);
    actuals::app::logsetup::at_exit();
    std::process::exit(rc);
}
