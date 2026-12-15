//! The window.
//!
//! Immediate mode: every frame draws whatever the state is now, and the state changes only here, from what
//! the person did and from what the threads talking to the service have sent back. Nothing waits on the
//! network on the thread that draws -- each request is a thread of its own, which posts its answer and asks
//! for a repaint -- so the window stays alive however slow the service is.

mod account;
mod sign_in;
pub mod theme;

#[cfg(test)]
mod offscreen;

use crate::api::{self, Client, Problem, Session, User};
use crate::people::{self, List, People, Person};
use crate::store::{self, Kept, Places, Settings};
use crate::update::{self, Newer};
use eframe::egui;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Held while the sign-in is saved or forgotten. Both happen on threads, and a sign-out followed quickly by
/// a sign-in must not have the forgetting land after the saving.
static KEEPING: Mutex<()> = Mutex::new(());

/// The mark, decoded by the build script into raw pixels.
const MARK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/mark.rgba"));
include!(concat!(env!("OUT_DIR"), "/mark.rs"));
const MARK_CLASSIC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/mark-classic.rgba"));

/// The mark the App icon switch chose: the new drawing, or the classic winged picture.
fn mark(classic: bool) -> &'static [u8] {
    if classic {
        MARK_CLASSIC
    } else {
        MARK
    }
}

/// The new icon's window and taskbar picture, at [WINDOW_SIDE]: drawn for that size rather than shrunk by Windows.
const WINDOW: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/window.rgba"));

fn window_icon(classic: bool) -> egui::IconData {
    let (rgba, side) = if classic {
        (MARK_CLASSIC, MARK_SIDE)
    } else {
        (WINDOW, WINDOW_SIDE)
    };
    egui::IconData {
        rgba: rgba.to_vec(),
        width: side as u32,
        height: side as u32,
    }
}

pub const TITLE: &str = "Noctorium Account";

/// Opens the window, and returns when it is closed. The error is only ever "no window could be opened".
pub fn run() -> Result<(), String> {
    let places = Places::system();
    let service = api::service_url();
    // Read before the window opens: on Linux, the keyring may ask for its password, and that is better
    // asked before there is a window than while one sits frozen behind the question.
    let start = Start::load(&places, &service);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_app_id("noctorium-account")
            .with_inner_size([920.0, 820.0])
            .with_min_inner_size([620.0, 540.0])
            .with_icon(window_icon(start.settings.classic_icon)),
        ..Default::default()
    };
    eframe::run_native(
        TITLE,
        options,
        Box::new(move |cc| {
            theme::install(&cc.egui_ctx);
            let effects = Effects::Threads {
                ctx: cc.egui_ctx.clone(),
                places: places.clone(),
            };
            Ok(Box::new(App::new(
                &cc.egui_ctx,
                service,
                places,
                start,
                effects,
            )))
        }),
    )
    .map_err(|e| e.to_string())
}

/// What is known before the window opens.
pub struct Start {
    pub token: Option<(String, Kept)>,
    pub settings: Settings,
}

impl Start {
    pub fn load(places: &Places, service: &str) -> Start {
        Start {
            token: store::load_token(places, service),
            settings: Settings::load(places),
        }
    }
}

/// The switch that ends a browser sign-in's wait; one equals only itself.
#[derive(Debug, Clone, Default)]
pub struct Stop(Arc<AtomicBool>);

impl PartialEq for Stop {
    fn eq(&self, other: &Stop) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// What a call to the account service was for, so its answer lands in the right place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Who the account is: its name, email, picture, password, two-step and linked ways.
    Me,
    /// The Last.fm and ListenBrainz linked to it.
    Scrobblers,
    /// A change: once it is made, the account is read again.
    Change,
    /// Starting the authenticator: the secret and the QR code come back.
    TotpStart,
    /// Confirming the authenticator, or new backup codes: the codes come back.
    BackupCodes,
    /// Deleting the account: once done, signed out.
    Delete,
    /// The picture's dialog closed with nothing chosen.
    Picked,
    /// People: a search or a list, the asking numbered.
    People(u64),
    /// Somebody's profile, to open.
    Person,
    /// Somebody, as they are after being followed or not.
    Acted,
}

impl Purpose {
    /// Only reading, so nothing else waits for it.
    fn quiet(self) -> bool {
        matches!(
            self,
            Purpose::Me | Purpose::Scrobblers | Purpose::People(_) | Purpose::Person
        )
    }
}

/// Something to do away from the window.
#[derive(Debug, Clone, PartialEq)]
pub enum Job {
    SignIn {
        email: String,
        password: String,
    },
    SignUp {
        email: String,
        password: String,
        name: String,
    },
    SignOut,
    CheckForUpdate,
    BrowserStart,
    Verify(Box<api::Challenge>, Codes),
    TelegramCode(Box<api::Challenge>),
    /// Waits for the browser sign-in until it is allowed, lapses, or the switch is set.
    BrowserWait(api::DeviceStart, Stop),
    /// One call to the account service with the sign-in.
    Call {
        token: String,
        method: &'static str,
        path: String,
        body: Option<Value>,
        jpeg: Option<Vec<u8>>,
        purpose: Purpose,
    },
    /// A token handed back by an email or password change, put away in place of the old one.
    Keep(String),
    /// A picture chosen from a file, made into the account's JPEG, and sent.
    Picture {
        token: String,
    },
}

/// What a job sends back. Each carries the sign-in it was started under, so an answer that arrives after
/// signing out -- or after signing in as somebody else -- is dropped rather than shown.
enum Reply {
    Session(u64, Result<(Session, Option<String>), Problem>),
    Newer(Option<Newer>),
    BrowserCode(u64, Result<api::DeviceStart, Problem>),
    /// What became of asking Telegram for a code: nothing to say, or why not.
    Telegram(u64, Result<(), Problem>),
    Called(u64, Purpose, Result<Value, Problem>),
}

/// How jobs are done: on threads, for real; or written down and left undone, for the tests, which then
/// know exactly what the window asked for without anything leaving the machine.
pub enum Effects {
    Threads {
        ctx: egui::Context,
        places: Places,
    },
    #[cfg_attr(not(test), allow(dead_code))]
    Recorded(Vec<Job>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    SignIn,
    Create,
}

/// The form, and whatever it last had to say.
pub struct SignInForm {
    pub mode: Mode,
    pub email: String,
    pub password: String,
    pub name: String,
    pub busy: bool,
    pub problem: Option<String>,
    /// Why the form is showing, when it is not the person's own doing: a sign-in that ran out.
    pub notice: Option<String>,
    /// A browser sign-in waiting to be allowed, and the switch that stops its wait.
    pub browser: Option<Box<(api::DeviceStart, Stop)>>,
    /// After the password: two-step verification waiting for its codes, and what has been typed for them.
    pub verify: Option<Box<api::Challenge>>,
    pub codes: Box<Codes>,
}

/// The codes typed for two-step verification, and which way was picked this time.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Codes {
    pub totp: String,
    pub telegram: String,
    pub backup: String,
    pub use_backup: bool,
    pub choice: Option<String>,
}

impl SignInForm {
    fn new(email: String, notice: Option<String>) -> SignInForm {
        SignInForm {
            mode: Mode::SignIn,
            email,
            password: String::new(),
            name: String::new(),
            busy: false,
            problem: None,
            notice,
            browser: None,
            verify: None,
            codes: Box::default(),
        }
    }
}

/// The account as the service last described it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Profile {
    pub has_password: bool,
    pub totp: bool,
    pub telegram_codes: bool,
    pub strict: bool,
    pub discord: bool,
    pub telegram: bool,
    /// What people find the account by; none from a service from before usernames.
    pub username: Option<String>,
    /// Private: the rest of the profile is for friends.
    pub private: bool,
    /// Friends, followers, following.
    pub people: [i64; 3],
}

impl Profile {
    /// From `/api/auth/me`'s `user`.
    pub fn from_me(user: &Value) -> Profile {
        let flag = |a: &str, b: &str| user[a][b].as_bool().unwrap_or(false);
        Profile {
            has_password: user["hasPassword"].as_bool().unwrap_or(false),
            totp: flag("twoStep", "totp"),
            telegram_codes: flag("twoStep", "telegram"),
            strict: flag("twoStep", "strict"),
            discord: flag("linked", "discord"),
            telegram: flag("linked", "telegram"),
            username: user["username"].as_str().map(str::to_string),
            private: user["private"].as_bool().unwrap_or(false),
            people: ["friends", "followers", "following"]
                .map(|of| user["people"][of].as_i64().unwrap_or(0)),
        }
    }

    /// Whether a change of email, password or deleting needs a two-step code as well as the password.
    pub fn asks_for_code(&self) -> bool {
        self.totp || self.telegram_codes
    }
}

/// What has been typed on the account page, kept between frames.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Typed {
    pub name: String,
    /// A new username; none while nothing has been typed over the one there is.
    pub username: Option<String>,
    pub email: String,
    pub password: String,
    pub confirm: String,
    /// The password the account has now, which a change of email or password, or deleting, asks for.
    pub current: String,
    /// A two-step code, for whatever asks for one.
    pub code: String,
    pub listenbrainz: String,
    /// "DELETE", typed to delete the account.
    pub delete: String,
}

/// Signed in.
pub struct Board {
    pub token: String,
    pub user: Option<User>,
    pub profile: Option<Profile>,
    pub scrobblers: Option<Value>,
    pub people: People,
    pub typed: Typed,
    /// A change on its way.
    pub busy: bool,
    /// What the last change came to, in words, and whether it went wrong.
    pub said: Option<(String, bool)>,
    /// The authenticator being set up: its secret, and the QR code as a texture.
    pub totp_setup: Option<(String, Option<egui::TextureHandle>)>,
    /// Backup codes, once, just after they are made.
    pub backup_codes: Option<Vec<String>>,
    /// Where the token is kept, when that is somewhere worth mentioning.
    pub kept_note: Option<String>,
}

pub enum Screen {
    SignIn(SignInForm),
    Board(Box<Board>),
}

/// What the person asked for, gathered while drawing and done once the frame is drawn.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// The App icon switch: true for the classic picture.
    AppIcon(bool),
    Submit,
    SwitchMode(Mode),
    Refresh,
    SignOut,
    BrowserSignIn,
    BrowserCancel,
    Verify,
    TelegramCode,
    VerifyCancel,
    /// A change to the profile (`/api/account/profile`): the action and its fields.
    Profile(&'static str, Value),
    /// A change to two-step verification (`/api/account/security`).
    Security(&'static str, Value),
    /// Choosing a picture from a file, for the profile.
    ChoosePicture,
    LinkListenBrainz,
    /// Looks for what is typed, or shows one of the person's own lists.
    FindPeople,
    ShowPeople(List),
    /// Somebody's profile, opened or (with none) closed.
    OpenPerson(Option<String>),
    /// `follow`, `unfollow` or `remove`.
    ActOnPerson(String, &'static str),
    Unlink(&'static str),
    Said(String, bool),
}

pub struct App {
    pub service: String,
    places: Places,
    effects: Effects,
    sender: Sender<Reply>,
    replies: Receiver<Reply>,
    pub screen: Screen,
    pub settings: Settings,
    pub newer: Option<Newer>,
    mark: egui::TextureHandle,
    /// Which sign-in this is; see [Reply].
    epoch: u64,
}

impl App {
    pub fn new(
        ctx: &egui::Context,
        service: String,
        places: Places,
        start: Start,
        effects: Effects,
    ) -> App {
        let (sender, replies) = channel();
        let mark = ctx.load_texture(
            "mark",
            egui::ColorImage::from_rgba_unmultiplied(
                [MARK_SIDE, MARK_SIDE],
                mark(start.settings.classic_icon),
            ),
            egui::TextureOptions::LINEAR,
        );
        let settings = start.settings;
        let mut app = App {
            service,
            places,
            effects,
            sender,
            replies,
            screen: Screen::SignIn(SignInForm::new(settings.email.clone(), None)),
            settings,
            newer: None,
            mark,
            epoch: 0,
        };
        if let Some((token, kept)) = start.token {
            let user = app.settings.user_for(&app.service).cloned();
            app.open_board(token, user, kept.note());
        }
        if std::env::var_os("NOCTORIUM_NO_UPDATE_CHECK").is_none() {
            app.run(Job::CheckForUpdate);
        }
        app
    }

    pub fn mark(&self) -> &egui::TextureHandle {
        &self.mark
    }

    /// The window's icon and the mark drawn in it, and the choice kept for next time.
    fn set_app_icon(&mut self, ctx: &egui::Context, classic: bool) {
        self.settings.classic_icon = classic;
        let _ = self.settings.save(&self.places);
        self.mark = ctx.load_texture(
            "mark",
            egui::ColorImage::from_rgba_unmultiplied([MARK_SIDE, MARK_SIDE], mark(classic)),
            egui::TextureOptions::LINEAR,
        );
        ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(std::sync::Arc::new(
            window_icon(classic),
        ))));
    }

    /// The jobs asked for so far, when they are being written down rather than done.
    #[cfg(test)]
    pub fn jobs(&self) -> &[Job] {
        match &self.effects {
            Effects::Recorded(jobs) => jobs,
            Effects::Threads { .. } => &[],
        }
    }

    fn run(&mut self, job: Job) {
        let (ctx, places) = match &mut self.effects {
            Effects::Recorded(jobs) => {
                jobs.push(job);
                return;
            }
            Effects::Threads { ctx, places } => (ctx.clone(), places.clone()),
        };
        let sender = self.sender.clone();
        let service = self.service.clone();
        let epoch = self.epoch;
        std::thread::spawn(move || {
            let client = Client::new(&service);
            let reply = match job {
                Job::SignIn { email, password } => Some(Reply::Session(
                    epoch,
                    client
                        .sign_in(&email, &password)
                        .map(|s| keep(&places, &service, s)),
                )),
                Job::SignUp {
                    email,
                    password,
                    name,
                } => Some(Reply::Session(
                    epoch,
                    client
                        .sign_up(&email, &password, &name)
                        .map(|s| keep(&places, &service, s)),
                )),
                Job::SignOut => {
                    let _held = KEEPING
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    store::sign_out(&places, &service);
                    None
                }
                Job::Keep(token) => {
                    let _held = KEEPING
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let _ = store::save_token(&places, &service, &token);
                    None
                }
                Job::Picture { token } => match crate::picture::pick() {
                    // Cancelled: nothing to say.
                    None => Some(Reply::Called(epoch, Purpose::Picked, Ok(Value::Null))),
                    Some(path) => {
                        let sent = std::fs::read(&path)
                            .map_err(|e| e.to_string())
                            .and_then(|bytes| crate::picture::avatar_jpeg(&bytes))
                            .map_err(Problem::Refused)
                            .and_then(|jpeg| {
                                client.call(
                                    &token,
                                    "POST",
                                    "/api/account/avatar",
                                    None,
                                    Some(&jpeg),
                                )
                            });
                        Some(Reply::Called(epoch, Purpose::Change, sent))
                    }
                },
                Job::CheckForUpdate => Some(Reply::Newer(update::check(crate::version()))),
                Job::BrowserStart => Some(Reply::BrowserCode(epoch, client.start_device())),
                Job::Verify(asked, codes) => Some(Reply::Session(
                    epoch,
                    client
                        .verify(&asked, &codes.totp, &codes.telegram, &codes.backup)
                        .map(|s| keep(&places, &service, s)),
                )),
                Job::TelegramCode(asked) => {
                    Some(Reply::Telegram(epoch, client.send_telegram_code(&asked)))
                }
                Job::Call {
                    token,
                    method,
                    path,
                    body,
                    jpeg,
                    purpose,
                } => Some(Reply::Called(
                    epoch,
                    purpose,
                    client.call(&token, method, &path, body.as_ref(), jpeg.as_deref()),
                )),
                Job::BrowserWait(start, cancelled) => {
                    let until = std::time::Instant::now() + Duration::from_secs(start.expires_in);
                    let mut reply = Some(Reply::Session(
                        epoch,
                        Err(Problem::Refused(
                            "The code expired. Start again for a new one.".into(),
                        )),
                    ));
                    while std::time::Instant::now() < until {
                        std::thread::sleep(Duration::from_secs(start.interval.clamp(1, 30)));
                        if cancelled.0.load(Ordering::Relaxed) {
                            reply = None;
                            break;
                        }
                        match client.poll_device(&start.poll_token) {
                            // Still waiting, or not reached this time: asked again.
                            Ok(None) | Err(Problem::Offline | Problem::Server(_)) => {}
                            Ok(Some(session)) => {
                                reply = Some(Reply::Session(
                                    epoch,
                                    Ok(keep(&places, &service, session)),
                                ));
                                break;
                            }
                            Err(problem) => {
                                reply = Some(Reply::Session(epoch, Err(problem)));
                                break;
                            }
                        }
                    }
                    reply
                }
            };
            if let Some(reply) = reply {
                let _ = sender.send(reply);
                ctx.request_repaint();
            }
        });
    }

    /// A call to the account service with this sign-in.
    fn call(
        &mut self,
        method: &'static str,
        path: &str,
        body: Option<Value>,
        jpeg: Option<Vec<u8>>,
        purpose: Purpose,
    ) {
        let Screen::Board(board) = &mut self.screen else {
            return;
        };
        if !purpose.quiet() {
            board.busy = true;
            board.said = None;
        }
        let token = board.token.clone();
        self.run(Job::Call {
            token,
            method,
            path: path.to_string(),
            body,
            jpeg,
            purpose,
        });
    }

    /// Reads the account afresh: who it is, and what is linked.
    fn read_account(&mut self) {
        self.call("GET", "/api/auth/me", None, None, Purpose::Me);
        self.call("GET", "/api/scrobblers", None, None, Purpose::Scrobblers);
    }

    /// Asks for whatever People is to show.
    fn load_people(&mut self) {
        let Screen::Board(board) = &mut self.screen else {
            return;
        };
        let people = &mut board.people;
        people.id += 1;
        people.loading = true;
        people.opened = None;
        people.found.clear();
        let (path, id) = (people.path(), people.id);
        self.call("GET", &path, None, None, Purpose::People(id));
    }

    /// Opens the account page for [token], and reads the account.
    fn open_board(&mut self, token: String, user: Option<User>, kept_note: Option<String>) {
        self.epoch += 1;
        let name = user
            .as_ref()
            .map(|u| u.display_name.clone())
            .unwrap_or_default();
        self.screen = Screen::Board(Box::new(Board {
            token,
            user,
            profile: None,
            scrobblers: None,
            people: People::default(),
            typed: Typed {
                name,
                ..Typed::default()
            },
            busy: false,
            said: None,
            totp_setup: None,
            backup_codes: None,
            kept_note,
        }));
        self.read_account();
    }

    /// Back to the form, forgetting the sign-in. [notice] says why, when it was not the person's choice.
    fn sign_out(&mut self, notice: Option<String>) {
        self.epoch += 1;
        self.run(Job::SignOut);
        self.settings.user = None;
        let _ = self.settings.save(&self.places);
        self.screen = Screen::SignIn(SignInForm::new(self.settings.email.clone(), notice));
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(reply) = self.replies.try_recv() {
            match reply {
                Reply::Newer(newer) => self.newer = newer,
                Reply::Session(epoch, result) if epoch == self.epoch => self.signed_in(result),
                Reply::BrowserCode(epoch, result) if epoch == self.epoch => {
                    self.browser_code(result)
                }
                Reply::Telegram(epoch, result) if epoch == self.epoch => {
                    let words = match result {
                        Ok(()) => "Sent. Check Telegram for the code.".to_string(),
                        Err(problem) => problem.message(),
                    };
                    if let Screen::SignIn(form) = &mut self.screen {
                        form.problem = Some(words);
                    }
                }
                Reply::Called(epoch, purpose, result) if epoch == self.epoch => {
                    self.called(ctx, purpose, result)
                }
                // From an earlier sign-in.
                _ => {}
            }
        }
    }

    fn called(&mut self, ctx: &egui::Context, purpose: Purpose, result: Result<Value, Problem>) {
        let answer = match result {
            Ok(answer) => answer,
            Err(Problem::SignedOut) => return self.sign_out(Some(Problem::SignedOut.message())),
            Err(problem) => {
                if let Screen::Board(board) = &mut self.screen {
                    if matches!(purpose, Purpose::People(_)) {
                        board.people.loading = false;
                    }
                    if purpose != Purpose::Me && purpose != Purpose::Scrobblers {
                        board.busy = false;
                        board.said = Some((problem.message(), true));
                    }
                }
                return;
            }
        };
        // An email or password change hands back a new token: the old one is signed out with every other device.
        if let Some(token) = answer["token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .map(str::to_string)
        {
            self.run(Job::Keep(token.clone()));
            if let Screen::Board(board) = &mut self.screen {
                board.token = token;
            }
        }
        match purpose {
            Purpose::Picked => {
                if let Screen::Board(board) = &mut self.screen {
                    board.busy = false;
                }
                return;
            }
            Purpose::Delete => return self.sign_out(Some("Your account was deleted.".into())),
            Purpose::Me => {
                let Ok(user) = serde_json::from_value::<User>(answer["user"].clone()) else {
                    return;
                };
                self.settings.user = Some(user.clone());
                self.settings.service = self.service.clone();
                let _ = self.settings.save(&self.places);
                if let Screen::Board(board) = &mut self.screen {
                    if board.typed.name.is_empty()
                        || board.user.as_ref().map(|u| &u.display_name) == Some(&board.typed.name)
                    {
                        board.typed.name = user.display_name.clone();
                    }
                    board.profile = Some(Profile::from_me(&answer["user"]));
                    board.user = Some(user);
                }
                return;
            }
            Purpose::Scrobblers => {
                if let Screen::Board(board) = &mut self.screen {
                    board.scrobblers = Some(answer);
                }
                return;
            }
            Purpose::People(id) => {
                if let Screen::Board(board) = &mut self.screen {
                    if id == board.people.id {
                        board.people.loading = false;
                        board.people.found =
                            serde_json::from_value(answer["people"].clone()).unwrap_or_default();
                    }
                }
                return;
            }
            Purpose::Person | Purpose::Acted => {
                if let Screen::Board(board) = &mut self.screen {
                    if let Ok(person) = serde_json::from_value::<Person>(answer["person"].clone()) {
                        if purpose == Purpose::Person {
                            board.people.opened = Some(person);
                        } else {
                            board.people.replace(person);
                        }
                    }
                    if purpose == Purpose::Person {
                        return;
                    }
                    board.busy = false;
                }
                // For how many there are now.
                self.call("GET", "/api/auth/me", None, None, Purpose::Me);
                return;
            }
            Purpose::TotpStart => {
                if let Screen::Board(board) = &mut self.screen {
                    let qr = answer["qr"].as_str().and_then(qr_texture).map(|image| {
                        ctx.load_texture("totp-qr", image, egui::TextureOptions::NEAREST)
                    });
                    board.totp_setup = Some((
                        answer["secret"].as_str().unwrap_or_default().to_string(),
                        qr,
                    ));
                }
            }
            Purpose::BackupCodes => {
                if let Screen::Board(board) = &mut self.screen {
                    board.totp_setup = None;
                    board.backup_codes = answer["backupCodes"].as_array().map(|codes| {
                        codes
                            .iter()
                            .filter_map(|c| c.as_str().map(str::to_string))
                            .collect()
                    });
                }
            }
            Purpose::Change => {}
        }
        if let Screen::Board(board) = &mut self.screen {
            board.busy = false;
            board.said = Some(("Done.".into(), false));
            let typed = &mut board.typed;
            typed.username = None;
            typed.password.clear();
            typed.confirm.clear();
            typed.current.clear();
            typed.code.clear();
            typed.listenbrainz.clear();
            typed.email.clear();
        }
        self.read_account();
    }

    fn browser_code(&mut self, result: Result<api::DeviceStart, Problem>) {
        let Screen::SignIn(form) = &mut self.screen else {
            return;
        };
        form.busy = false;
        match result {
            Ok(start) => {
                let cancelled = Stop::default();
                form.browser = Some(Box::new((start.clone(), cancelled.clone())));
                if let Effects::Threads { ctx, .. } = &self.effects {
                    ctx.open_url(egui::OpenUrl::new_tab(&start.url));
                }
                self.run(Job::BrowserWait(start, cancelled));
            }
            Err(problem) => form.problem = Some(problem.message()),
        }
    }

    fn signed_in(&mut self, result: Result<(Session, Option<String>), Problem>) {
        match result {
            Ok((session, kept_note)) => {
                self.settings.signed_in(&session, &self.service);
                let _ = self.settings.save(&self.places);
                self.open_board(session.token, Some(session.user), kept_note);
            }
            Err(Problem::Verify(asked)) => {
                if let Screen::SignIn(form) = &mut self.screen {
                    form.busy = false;
                    form.problem = asked.message.clone();
                    form.verify = Some(Box::new(asked));
                }
            }
            Err(problem) => {
                if let Screen::SignIn(form) = &mut self.screen {
                    form.busy = false;
                    form.browser = None;
                    form.verify = None;
                    form.problem = Some(problem.message());
                }
            }
        }
    }

    fn act(&mut self, action: Action) {
        match action {
            // Done in [App::set_app_icon], which has the context the window's icon is changed through.
            Action::AppIcon(_) => {}
            Action::Submit => {
                let Screen::SignIn(form) = &mut self.screen else {
                    return;
                };
                if form.busy {
                    return;
                }
                if let Err(problem) = sign_in::check(form) {
                    form.problem = Some(problem);
                    return;
                }
                form.busy = true;
                form.problem = None;
                form.notice = None;
                let job = match form.mode {
                    Mode::SignIn => Job::SignIn {
                        email: form.email.trim().to_string(),
                        password: form.password.clone(),
                    },
                    Mode::Create => Job::SignUp {
                        email: form.email.trim().to_string(),
                        password: form.password.clone(),
                        name: form.name.trim().to_string(),
                    },
                };
                self.settings.email = form.email.trim().to_string();
                self.run(job);
            }
            Action::SwitchMode(mode) => {
                if let Screen::SignIn(form) = &mut self.screen {
                    form.mode = mode;
                    form.problem = None;
                }
            }
            Action::Refresh => {
                if matches!(self.screen, Screen::Board(_)) {
                    self.read_account();
                }
            }
            Action::SignOut => self.sign_out(None),
            Action::BrowserSignIn => {
                let Screen::SignIn(form) = &mut self.screen else {
                    return;
                };
                if form.busy || form.browser.is_some() {
                    return;
                }
                form.busy = true;
                form.problem = None;
                self.run(Job::BrowserStart);
            }
            Action::Verify => {
                let Screen::SignIn(form) = &mut self.screen else {
                    return;
                };
                let Some(asked) = form.verify.clone() else {
                    return;
                };
                if form.busy {
                    return;
                }
                form.busy = true;
                form.problem = None;
                let codes = std::mem::take(&mut form.codes);
                form.codes.choice = codes.choice.clone();
                self.run(Job::Verify(asked, *codes));
            }
            Action::TelegramCode => {
                if let Screen::SignIn(form) = &self.screen {
                    if let Some(asked) = form.verify.clone() {
                        self.run(Job::TelegramCode(asked));
                    }
                }
            }
            Action::VerifyCancel => {
                if let Screen::SignIn(form) = &mut self.screen {
                    form.verify = None;
                    *form.codes = Codes::default();
                    form.problem = None;
                }
            }
            Action::BrowserCancel => {
                if let Screen::SignIn(form) = &mut self.screen {
                    if let Some(waiting) = form.browser.take() {
                        let (_, cancelled) = *waiting;
                        cancelled.0.store(true, Ordering::Relaxed);
                    }
                }
            }
            Action::Profile(what, mut fields) => {
                fields["action"] = json!(what);
                let purpose = if what == "delete" {
                    Purpose::Delete
                } else {
                    Purpose::Change
                };
                self.call("POST", "/api/account/profile", Some(fields), None, purpose);
            }
            Action::Security(what, mut fields) => {
                fields["action"] = json!(what);
                let purpose = match what {
                    "totp-start" => Purpose::TotpStart,
                    "totp-confirm" | "backup-new" => Purpose::BackupCodes,
                    _ => Purpose::Change,
                };
                self.call("POST", "/api/account/security", Some(fields), None, purpose);
            }
            Action::ChoosePicture => {
                let Screen::Board(board) = &mut self.screen else {
                    return;
                };
                if board.busy {
                    return;
                }
                board.busy = true;
                board.said = None;
                let token = board.token.clone();
                self.run(Job::Picture { token });
            }
            Action::LinkListenBrainz => {
                let Screen::Board(board) = &self.screen else {
                    return;
                };
                let token = board.typed.listenbrainz.trim().to_string();
                self.call(
                    "PUT",
                    "/api/scrobblers/listenbrainz",
                    Some(json!({ "token": token })),
                    None,
                    Purpose::Change,
                );
            }
            Action::FindPeople => {
                if let Screen::Board(board) = &mut self.screen {
                    board.people.query = board.people.typed.clone();
                    self.load_people();
                }
            }
            Action::ShowPeople(list) => {
                if let Screen::Board(board) = &mut self.screen {
                    board.people.query.clear();
                    board.people.typed.clear();
                    board.people.list = list;
                    self.load_people();
                }
            }
            Action::OpenPerson(None) => {
                if let Screen::Board(board) = &mut self.screen {
                    board.people.opened = None;
                }
            }
            Action::OpenPerson(Some(username)) => {
                let path = people::person_path(&username);
                self.call("GET", &path, None, None, Purpose::Person);
            }
            Action::ActOnPerson(username, action) => {
                let path = people::person_path(&username);
                let body = json!({ "action": action });
                self.call("POST", &path, Some(body), None, Purpose::Acted);
            }
            Action::Unlink(site) => self.call(
                "DELETE",
                &format!("/api/scrobblers/{site}"),
                None,
                None,
                Purpose::Change,
            ),
            Action::Said(words, wrong) => {
                if let Screen::Board(board) = &mut self.screen {
                    board.said = Some((words, wrong));
                }
            }
        }
    }

    /// One frame: what has come back, then the screen, then what the person did on it.
    pub fn ui(&mut self, ctx: &egui::Context) {
        self.receive(ctx);
        let refresh_keys = ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::F5)
                || i.consume_key(egui::Modifiers::COMMAND, egui::Key::R)
        });
        let mut actions = Vec::new();
        if refresh_keys && matches!(self.screen, Screen::Board(_)) {
            actions.push(Action::Refresh);
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::PAGE))
            .show(ctx, |ui| match &self.screen {
                Screen::SignIn(_) => sign_in::show(ui, self, &mut actions),
                Screen::Board(_) => account::show(ui, self, &mut actions),
            });
        for action in actions {
            if let Action::AppIcon(classic) = action {
                self.set_app_icon(ctx, classic);
            }
            self.act(action);
        }
    }

    /// The form, mutably, for the sign-in screen to type into.
    pub fn form_mut(&mut self) -> Option<&mut SignInForm> {
        match &mut self.screen {
            Screen::SignIn(form) => Some(form),
            Screen::Board(_) => None,
        }
    }

    /// The account page, mutably, for typing into.
    pub fn board_mut(&mut self) -> Option<&mut Board> {
        match &mut self.screen {
            Screen::Board(board) => Some(board),
            Screen::SignIn(_) => None,
        }
    }
}

/// The authenticator's QR code, which the service sends as a PNG data URL, as an image for a texture.
fn qr_texture(data_url: &str) -> Option<egui::ColorImage> {
    let base64 = data_url.split_once("base64,")?.1;
    let bytes = decode_base64(base64)?;
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        image.as_raw(),
    ))
}

/// Standard base64, for the one data URL the service sends; no crate for a few lines.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let clean: Vec<u8> = text
        .bytes()
        .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
        .collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= value(*c)? << (18 - 6 * i);
        }
        let bytes = n.to_be_bytes();
        out.extend_from_slice(&bytes[1..chunk.len()]);
    }
    Some(out)
}

/// Puts a new sign-in's token away, on the job's own thread, since a keyring can be slow to answer.
fn keep(places: &Places, service: &str, session: Session) -> (Session, Option<String>) {
    let _held = KEEPING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let note = match store::save_token(places, service, &session.token) {
        Ok(kept) => kept.note(),
        Err(why) => Some(format!(
            "Your sign-in could not be saved ({why}), so you will be asked again next time."
        )),
    };
    (session, note)
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ui(ctx);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 1.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_are_found_and_followed() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.board_mut().unwrap().people.typed = "bo".into();
        app.act(Action::FindPeople);
        let bo = |friends: bool| json!({ "username": "bo", "name": "Bo", "private": true, "following": friends, "followsYou": true, "friends": friends });
        // An older asking's answer is let go.
        app.called(
            &ctx,
            Purpose::People(0),
            Ok(json!({ "people": [bo(true)] })),
        );
        assert!(app.board_mut().unwrap().people.found.is_empty());
        app.called(
            &ctx,
            Purpose::People(1),
            Ok(json!({ "people": [bo(false)] })),
        );
        assert_eq!(
            app.board_mut().unwrap().people.found[0].line(),
            "@bo · Follows you"
        );
        app.act(Action::ActOnPerson("bo".into(), "follow"));
        assert!(app.board_mut().unwrap().busy);
        app.called(&ctx, Purpose::Acted, Ok(json!({ "person": bo(true) })));
        let board = app.board_mut().unwrap();
        assert!(!board.busy && board.people.found[0].friends);
        let asked: Vec<&str> = app
            .jobs()
            .iter()
            .filter_map(|job| match job {
                Job::Call { path, .. } => Some(path.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            asked.ends_with(&["/api/people?q=bo", "/api/people/bo", "/api/auth/me"]),
            "{asked:?}"
        );
    }

    fn app() -> App {
        let ctx = egui::Context::default();
        let folder =
            std::env::temp_dir().join(format!("noctorium-account-gui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let places = Places::at(folder);
        let start = Start {
            token: Some(("token-1".into(), Kept::Keyring)),
            settings: Settings::default(),
        };
        App::new(
            &ctx,
            "http://localhost:3000".into(),
            places,
            start,
            Effects::Recorded(Vec::new()),
        )
    }

    #[test]
    fn a_kept_sign_in_reads_the_account_and_its_links() {
        let app = app();
        let paths: Vec<&str> = app
            .jobs()
            .iter()
            .filter_map(|j| match j {
                Job::Call { path, .. } => Some(path.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(paths, vec!["/api/auth/me", "/api/scrobblers"]);
    }

    #[test]
    fn a_change_is_sent_with_its_action_and_a_new_token_is_kept() {
        let mut app = app();
        app.act(Action::Profile("name", json!({ "name": "Robin" })));
        let Some(Job::Call { path, body, .. }) = app.jobs().last() else {
            panic!()
        };
        assert_eq!(path, "/api/account/profile");
        assert_eq!(body.as_ref().unwrap()["action"], "name");
        app.called(
            &egui::Context::default(),
            Purpose::Change,
            Ok(json!({ "token": "token-2" })),
        );
        assert!(app.jobs().contains(&Job::Keep("token-2".into())));
        let Screen::Board(board) = &app.screen else {
            panic!()
        };
        assert_eq!(board.token, "token-2");
        assert_eq!(board.said, Some(("Done.".into(), false)));
    }

    #[test]
    fn deleting_signs_out_and_a_refused_change_says_why() {
        let mut app = app();
        app.called(
            &egui::Context::default(),
            Purpose::Change,
            Err(Problem::Refused("That password is not right.".into())),
        );
        let Screen::Board(board) = &app.screen else {
            panic!()
        };
        assert_eq!(
            board.said.as_ref().unwrap().0,
            "That password is not right."
        );
        app.called(
            &egui::Context::default(),
            Purpose::Delete,
            Ok(json!({ "ok": true })),
        );
        assert!(matches!(app.screen, Screen::SignIn(_)));
        assert!(app.jobs().contains(&Job::SignOut));
    }

    #[test]
    fn the_account_reads_its_two_step_and_links() {
        let profile = Profile::from_me(&json!({
            "hasPassword": true, "twoStep": { "totp": true, "telegram": false, "strict": false },
            "linked": { "discord": true, "telegram": false }
        }));
        assert!(profile.has_password && profile.totp && profile.discord && !profile.telegram);
        assert!(profile.asks_for_code());
    }

    #[test]
    fn base64_reads_back() {
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("aGk=").unwrap(), b"hi");
        assert_eq!(decode_base64("YWJj").unwrap(), b"abc");
    }
}
