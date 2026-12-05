use super::super::data::{Data, Login};
use super::super::model::{argv, command, item, marked, Action, Detail, Marker, Row};

const UNLOCKS: &str = "A login adds what needs the server: your own and your organizations' templates, organization settings, and sessions you drive from the browser. Sandboxes themselves never need it.";

pub fn rows(data: &Data) -> Vec<Row> {
    let mut rows = Vec::new();
    login(data, &mut rows);
    remote(data, &mut rows);
    clipboard(&mut rows);
    sandseal(&mut rows);
    rows
}

fn login(data: &Data, rows: &mut Vec<Row>) {
    rows.push(Row::Section("Login".into()));
    let api = super::super::data::api_url().unwrap_or_else(|| crate::cli::DEFAULT_API_URL.to_string());
    match data.login {
        Login::In { expires_in } => {
            let expires = expires_in.map(|s| format!("{}h {}m", s / 3600, (s % 3600) / 60)).unwrap_or_else(|| "never".into());
            let detail = Detail::new("Logged in")
                .field("Server", api)
                .field("Expires in", expires.clone())
                .gap()
                .text(UNLOCKS)
                .text("Enter logs out and removes the stored credentials.");
            let logout = Action::confirm("Log out and remove the stored credentials?", Action::run(&["logout"]));
            rows.push(marked(item("Logged in", expires, detail, Some(logout)), Marker::On));
        }
        Login::Expired => {
            let detail = Detail::new("The login expired").field("Server", api).gap().text(UNLOCKS).text("Enter logs in again in your browser.");
            rows.push(marked(command("Log in again", "expired", detail, &["login"]), Marker::Warn));
        }
        Login::Out => {
            let detail = Detail::new("Not logged in").field("Server", api).gap().text(UNLOCKS).text("Enter opens the login in your browser.");
            rows.push(command("Log in", "", detail, &["login"]));
        }
    }
}

fn remote(data: &Data, rows: &mut Vec<Row>) {
    rows.push(Row::Section("Remote access".into()));
    let login = |d: Detail| if data.logged_in() { d } else { d.warn("Needs a login.") };

    let detail = Detail::new("Pair a browser by QR code")
        .text("Pairs this machine with a browser session: prints a link to open in that browser — scan it on your phone — and waits until the browser confirms.");
    rows.push(command("Pair a browser (QR code)", "", detail, &["pair", "qr"]));

    let detail = Detail::new("Pair a browser with a password")
        .text("Prints a one-time password and the page to type it on, for a browser that cannot scan a code.");
    rows.push(command("Pair a browser (password)", "", detail, &["pair", "password"]));

    let detail = Detail::new("Connect this project to the dashboard").text(
        "Opens a remote session for this project without a sandbox and waits for the browser. To drive an agent in a sandbox from the browser, use Start as a remote session on the Sandboxes tab.",
    );
    rows.push(command("Connect to the dashboard", "", login(detail), &["connect", "."]));

    let chat = Action::input("Prompt for Claude Code", "", |prompt| argv(&["chat", ".", "--prompt", prompt]));
    let detail = Detail::new("Send one prompt").text(
        "Runs Claude Code on one prompt — on this machine, not in a sandbox — and streams its answer to a remote session in the dashboard.",
    );
    rows.push(item("Send one prompt…", "", login(detail), Some(chat)));
}

fn clipboard(rows: &mut Vec<Row>) {
    rows.push(Row::Section("Clipboard".into()));
    let about = "A sandbox on this machine can read your clipboard — paste a screenshot into the agent. For sandboxes on a server you reach over SSH, share this machine's clipboard with that server.";

    let setup = Action::input("Host, as you SSH to it", "", |host| argv(&["clipboard-share", "setup", host]));
    let detail = Detail::new("Share the clipboard with a server")
        .text(about)
        .text("Sets up the SSH forward, the server's half and, on macOS, a background service.");
    rows.push(item("Share with a server…", "", detail, Some(setup)));

    let remove = Action::input("Host to stop sharing with", "", |host| argv(&["clipboard-share", "remove", host]));
    let detail = Detail::new("Stop sharing with a server").text("Undoes the setup for that host.");
    rows.push(item("Stop sharing with a server…", "", detail, Some(remove)));

    let detail = Detail::new("Serve the clipboard now")
        .text(about)
        .text("Serves it in this terminal until Ctrl+C — for when the background service is not set up.");
    rows.push(command("Serve the clipboard now", "", detail, &["clipboard-share"]));
}

fn sandseal(rows: &mut Vec<Row>) {
    rows.push(Row::Section("Sandseal".into()));
    let detail = Detail::new("Update Sandseal")
        .field("Installed", env!("CARGO_PKG_VERSION"))
        .gap()
        .text("Downloads the latest release and replaces this binary.");
    rows.push(command("Update Sandseal", env!("CARGO_PKG_VERSION"), detail, &["update"]));
}
