mod desktop;
mod epub;
mod files;
mod font;
mod mcp;
mod model;
mod sleep;
mod wifi;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match mcp::run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
