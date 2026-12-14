use std::{
    collections::hash_map::DefaultHasher,
    env,
    error::Error,
    fs,
    hash::{Hash, Hasher},
    io::{self, IsTerminal, Read, Write},
    net::{Ipv4Addr, SocketAddr},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use clap::{Parser, Subcommand};

use crate::{
    db::{Db, DbKey, DesktopKeyStore},
    toggl, web,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const DEFAULT_PORT: u16 = 54876;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Alternate database path, useful for previewing an import and UI tests.
    #[arg(long, global = true)]
    database: Option<PathBuf>,

    #[command(subcommand)]
    command: Operation,
}

#[derive(Subcommand)]
enum Operation {
    /// Serve Chron on IPv4 loopback in the foreground.
    Serve {
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
    },
    /// Start or reuse Chron and open its browser window.
    Open {
        #[arg(long, default_value_t = DEFAULT_PORT, value_parser = clap::value_parser!(u16).range(1..))]
        port: u16,
    },
    /// Save a consistent copy to a new SQLite file.
    Backup { destination: PathBuf },
    /// Restore a Chron backup to a new SQLite file.
    Restore {
        source: PathBuf,
        destination: PathBuf,
    },
    /// Encrypt an existing database and print its recovery key.
    Encrypt,
    /// Restore the key for an encrypted database into the desktop keyring.
    RecoverKey,
    /// Download one Toggl Focus workspace to a private archive.
    TogglDownload {
        #[arg(long)]
        archive: PathBuf,
        #[arg(long, value_name = "YYYY-MM-DD")]
        from: String,
        #[arg(long, value_name = "YYYY-MM-DD")]
        through: String,
        #[arg(long)]
        organization: i64,
        #[arg(long)]
        workspace: i64,
        /// Read the API key from a private file instead of TOGGL_FOCUS_API_KEY.
        #[arg(long)]
        key_file: Option<PathBuf>,
    },
    /// Preview or apply an archived Toggl Focus import.
    TogglImport {
        #[arg(long)]
        archive: PathBuf,
        #[arg(long)]
        apply: bool,
    },
}

pub(crate) fn run() -> Result<()> {
    let Cli { database, command } = Cli::parse();

    match command {
        Operation::TogglDownload {
            archive,
            from,
            through,
            organization,
            workspace,
            key_file,
        } => toggl::download(
            &archive,
            &from,
            &through,
            Some((organization, workspace)),
            &focus_key(key_file)?,
        )?,
        Operation::Restore {
            source,
            destination,
        } => {
            Db::restore(&source, &destination)?;
            println!("Backup restored to {}", destination.display());
        }
        Operation::Encrypt => encrypt_database(&normalize_db_path(database)?)?,
        Operation::RecoverKey => recover_database_key(&normalize_db_path(database)?)?,
        Operation::Serve { port } => {
            let path = normalize_db_path(database)?;
            let db = Db::new(path.clone())?;
            let instance = identity(&path.canonicalize()?);
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?
                .block_on(web::serve(
                    db,
                    SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
                    instance,
                ))?;
        }
        Operation::Open { port } => open(&normalize_db_path(database)?, port)?,
        Operation::Backup { destination } => {
            let path = normalize_db_path(database)?;
            if !path.is_file() {
                return Err("The Chron database does not exist yet".into());
            }
            Db::new(path)?.backup(&destination)?;
            println!("Backup saved to {}", destination.display());
        }
        Operation::TogglImport { archive, apply } => {
            let path = normalize_db_path(database)?;
            let existing = path.is_file();
            let db = Db::new(path.clone())?;
            if apply && existing {
                let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
                let backup = path.with_file_name(format!("chron-before-toggl-{stamp}.sqlite3"));
                db.backup(&backup)?;
                println!("Backup saved to {}", backup.display());
            }
            toggl::import(&db, &archive, apply)?;
        }
    }
    Ok(())
}

fn encrypt_database(path: &Path) -> Result<()> {
    let store = DesktopKeyStore;
    let encrypted = Db::encrypt(path, &store, |key, _salt| {
        require_interactive_terminal()?;
        let recovery_key = key.to_recovery_string();
        println!(
            "Save this recovery key somewhere safe.\n\n{}\n",
            recovery_key.as_str()
        );
        print!("Type `saved` after you have saved it: ");
        io::stdout().flush()?;
        let mut confirmation = String::new();
        io::stdin().read_line(&mut confirmation)?;
        if !confirmation.trim().eq_ignore_ascii_case("saved") {
            return Err(crate::db::DbError::Invalid(
                "encryption cancelled before the database was changed".into(),
            ));
        }
        Ok(())
    })?;
    if encrypted {
        println!(
            "Encrypted {} and saved its key in the desktop keyring.",
            path.display()
        );
    } else {
        println!("{} is already encrypted.", path.display());
    }
    Ok(())
}

fn recover_database_key(path: &Path) -> Result<()> {
    if !io::stdin().is_terminal() {
        return Err("enter the recovery key from an interactive terminal".into());
    }
    let recovery_key = zeroize::Zeroizing::new(rpassword::prompt_password("Recovery key: ")?);
    let key = DbKey::from_recovery_string(&recovery_key)?;
    Db::recover_key(path, &DesktopKeyStore, &key)?;
    println!("Recovery key saved to the desktop keyring.");
    Ok(())
}

fn require_interactive_terminal() -> std::result::Result<(), crate::db::DbError> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(crate::db::DbError::Invalid(
            "encryption setup requires an interactive terminal".into(),
        ));
    }
    Ok(())
}

fn focus_key(key_file: Option<PathBuf>) -> Result<String> {
    let key = if let Some(path) = key_file {
        let file = fs::File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
            return Err("The key must be in a private regular file, for example mode 0600".into());
        }
        let mut contents = String::new();
        file.take(4097).read_to_string(&mut contents)?;
        contents
    } else {
        env::var("TOGGL_FOCUS_API_KEY")
            .map_err(|_| "Provide a Toggl Focus API key with --key-file or TOGGL_FOCUS_API_KEY")?
    };
    let key = key.trim();
    if key.is_empty() || key.len() > 4096 || key.chars().any(char::is_whitespace) {
        return Err("The Toggl Focus API key is empty or malformed".into());
    }
    Ok(key.into())
}

fn normalize_db_path(path: Option<PathBuf>) -> Result<PathBuf> {
    let path = match path {
        Some(path) => path,
        None => {
            let base = env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute());
            let base = match base {
                Some(path) => path,
                None => PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?)
                    .join(".local/share"),
            };
            base.join("chron/chron.sqlite3")
        }
    };
    let absolute = std::path::absolute(path)?;
    Ok(absolute.canonicalize().unwrap_or(absolute))
}

fn identity(path: &Path) -> String {
    let mut hash = DefaultHasher::new();
    path.hash(&mut hash);
    format!("chron/{:016x}", hash.finish())
}

fn uses_rpm_user_service(executable: &Path, database: &Path, port: u16) -> bool {
    port == DEFAULT_PORT
        && executable == Path::new("/usr/bin/chron")
        && Path::new("/usr/lib/systemd/user/chron.service").is_file()
        && env::var_os("HOME")
            .and_then(|home| {
                let directory = PathBuf::from(home)
                    .join(".local/share/chron")
                    .canonicalize()
                    .ok()?;
                let path = directory.join("chron.sqlite3");
                Some(path.canonicalize().unwrap_or(path))
            })
            .is_some_and(|path| database == path)
}

fn open(database: &Path, port: u16) -> Result<()> {
    if let Some(parent) = database.parent() {
        fs::create_dir_all(parent)?;
    }
    let parent = database
        .parent()
        .ok_or("The database path needs a parent directory")?
        .canonicalize()?;
    let database = parent.join(
        database
            .file_name()
            .ok_or("The database path needs a file name")?,
    );
    let origin = format!("http://127.0.0.1:{port}");
    let identity = identity(&database);
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(300))
        .build()?;
    let health_url = format!("{origin}/healthz");

    let ready = || -> Result<bool> {
        match client.get(&health_url).send() {
            Ok(response) => {
                if response.status().is_success() && response.text()? == identity {
                    Ok(true)
                } else {
                    Err(format!(
                        "Port {port} is already serving a different application or Chron database"
                    )
                    .into())
                }
            }
            Err(error) if error.is_connect() || error.is_timeout() => Ok(false),
            Err(error) => Err(error.into()),
        }
    };
    if !ready()? {
        let executable = env::current_exe()?;
        let mut child = if uses_rpm_user_service(&executable, &database, port) {
            if !Command::new("systemctl")
                .args(["--user", "start", "chron.service"])
                .status()?
                .success()
            {
                return Err("Chron could not start its user service. Run `systemctl --user status chron.service` to see the startup error".into());
            }
            None
        } else {
            Some(
                Command::new(executable)
                    .arg("--database")
                    .arg(&database)
                    .args(["serve", "--port", &port.to_string()])
                    .process_group(0)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?,
            )
        };
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if ready()? {
                break;
            }
            let exited = match child.as_mut() {
                Some(child) => child.try_wait()?.is_some(),
                None => false,
            };
            if exited || Instant::now() >= deadline {
                return Err(
                    "Chron could not start. Run `chron serve` to see the startup error".into(),
                );
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
    if !Command::new("xdg-open").arg(origin).status()?.success() {
        return Err("Chron is running, but xdg-open could not open the browser".into());
    }
    Ok(())
}
