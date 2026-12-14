//! The account page: what account.noctorium.xyz's dashboard does, in the window. The picture, the name, the
//! email and the password; two-step verification; the Last.fm and ListenBrainz linked for scrobbling; and deleting.

use super::theme::{self, card, card_title, primary, secondary, FAINT, SUBTEXT, TEXT};
use super::{Action, App, Board, Profile};
use crate::people::{List, Person};
use eframe::egui::{self, RichText, Ui};
use serde_json::json;

/// What deleting asks to be typed, as the service checks it.
pub const DELETE_PHRASE: &str = "delete my account";

pub fn show(ui: &mut Ui, app: &mut App, actions: &mut Vec<Action>) {
    let service = app.service.clone();
    let newer = app.newer.clone();
    let mark = app.mark().clone();
    let mut classic = app.settings.classic_icon;
    let Some(board) = app.board_mut() else { return };
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let width = ui.available_width().min(760.0);
            ui.vertical_centered(|ui| {
                ui.set_max_width(width);
                ui.add_space(24.0);
                header(ui, board, &mark, actions);
                ui.add_space(14.0);
                if let Some(note) = &board.kept_note {
                    ui.label(
                        RichText::new(note)
                            .font(theme::regular(12.5))
                            .color(theme::WARNING),
                    );
                    ui.add_space(8.0);
                }
                if let Some((words, wrong)) = &board.said {
                    ui.label(
                        RichText::new(words)
                            .font(theme::regular(14.0))
                            .color(if *wrong {
                                theme::ERROR
                            } else {
                                theme::ACCENT_BRIGHT
                            }),
                    );
                    ui.add_space(8.0);
                }
                let Some(profile) = board.profile.clone() else {
                    ui.add(egui::Spinner::new().color(theme::ACCENT));
                    return;
                };
                section(ui, |ui| profile_card(ui, board, &profile, actions));
                if let Some(username) = &profile.username {
                    section(ui, |ui| people_card(ui, board, &profile, username, actions));
                }
                section(ui, |ui| two_step_card(ui, board, &profile, actions));
                section(ui, |ui| scrobbling_card(ui, board, actions));
                section(ui, |ui| delete_card(ui, board, &profile, actions));
                section(ui, |ui| {
                    let switch = egui::Checkbox::new(
                        &mut classic,
                        "Classic app icon: the winged picture, instead of the new purple drawing",
                    );
                    if ui.add(switch).changed() {
                        actions.push(Action::AppIcon(classic));
                    }
                });
                ui.add_space(8.0);
                super::sign_in::about(ui, &service, newer.as_ref());
                ui.add_space(24.0);
            });
        });
}

fn section(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), body);
    });
    ui.add_space(theme::GAP);
}

fn header(ui: &mut Ui, board: &Board, mark: &egui::TextureHandle, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.add(
            egui::Image::new(mark)
                .fit_to_exact_size(egui::vec2(40.0, 40.0))
                .corner_radius(10),
        );
        ui.add_space(10.0);
        ui.vertical(|ui| {
            let name = board
                .user
                .as_ref()
                .map_or("Your account", |u| u.display_name.as_str());
            ui.label(RichText::new(name).font(theme::bold(24.0)).color(TEXT));
            if let Some(email) = board
                .user
                .as_ref()
                .map(|u| u.email.as_str())
                .filter(|e| !e.is_empty())
            {
                ui.label(
                    RichText::new(email)
                        .font(theme::regular(13.0))
                        .color(SUBTEXT),
                );
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if secondary(ui, "Sign out").clicked() {
                actions.push(Action::SignOut);
            }
            if secondary(ui, "Refresh").on_hover_text("F5").clicked() {
                actions.push(Action::Refresh);
            }
        });
    });
}

/// A labelled line to type into.
fn field(ui: &mut Ui, label: &str, text: &mut String, secret: bool) {
    ui.label(RichText::new(label).font(theme::regular(12.5)).color(FAINT));
    ui.add(
        egui::TextEdit::singleline(text)
            .password(secret)
            .desired_width(f32::INFINITY),
    );
    ui.add_space(6.0);
}

/// The proof a change of email, password or deleting asks for: the password the account has, and a two-step code.
fn proof(ui: &mut Ui, board: &mut Board, profile: &Profile) {
    if profile.has_password {
        field(ui, "Your current password", &mut board.typed.current, true);
    }
    if profile.asks_for_code() {
        field(
            ui,
            "A two-step code (authenticator, Telegram or a backup code)",
            &mut board.typed.code,
            false,
        );
    }
}

fn code_or_none(code: &str) -> serde_json::Value {
    let code = code.trim();
    if code.is_empty() {
        serde_json::Value::Null
    } else {
        json!(code)
    }
}

/// The username and whether the profile is public, and finding and following others. Two people who follow each other
/// are friends.
fn people_card(
    ui: &mut Ui,
    board: &mut Board,
    profile: &Profile,
    username: &str,
    actions: &mut Vec<Action>,
) {
    card_title(ui, "People", None);
    let busy = board.busy;
    if board.people.id == 0 {
        actions.push(Action::ShowPeople(List::Friends));
    }

    let typed = board
        .typed
        .username
        .get_or_insert_with(|| username.to_string());
    field(ui, "Username", typed, false);
    let wanted = typed.trim().to_string();
    let ready = !busy && !wanted.is_empty() && wanted != username;
    if primary(ui, "Save username", 160.0, ready).clicked() {
        actions.push(Action::Profile("username", json!({ "username": wanted })));
    }
    ui.add_space(8.0);
    let mut private = profile.private;
    let words = if private {
        "Only friends see the rest of your profile. People can still find you."
    } else {
        "Public: everyone on Noctorium sees your profile."
    };
    let switch = egui::Checkbox::new(&mut private, "Private profile");
    if ui.add_enabled(!busy, switch).changed() {
        actions.push(Action::Profile("privacy", json!({ "private": private })));
    }
    ui.label(RichText::new(words).font(theme::regular(12.5)).color(FAINT));
    ui.add_space(12.0);

    let people = &mut board.people;
    ui.label(
        RichText::new("Find people by username or name")
            .font(theme::regular(12.5))
            .color(FAINT),
    );
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 80.0).max(120.0);
        let typing = ui.add(egui::TextEdit::singleline(&mut people.typed).desired_width(width));
        let enter = typing.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if secondary(ui, "Find").clicked() || enter {
            actions.push(Action::FindPeople);
        }
    });
    ui.horizontal_wrapped(|ui| {
        for (list, count) in List::ALL.into_iter().zip(profile.people) {
            let chosen = !people.searching() && people.list == list;
            let label = format!("{} {count}", list.label());
            if ui.selectable_label(chosen, label).clicked() {
                actions.push(Action::ShowPeople(list));
            }
        }
        if people.loading {
            ui.add(egui::Spinner::new().color(theme::ACCENT));
        }
    });
    ui.add_space(6.0);
    if let Some(person) = &people.opened {
        person_row(ui, person, true, busy, actions);
        ui.separator();
    }
    for person in &people.found {
        person_row(ui, person, false, busy, actions);
    }
    if people.found.is_empty() && people.id > 0 && !people.loading {
        ui.label(
            RichText::new(people.nobody())
                .font(theme::regular(13.0))
                .color(FAINT),
        );
    }
}

fn person_row(ui: &mut Ui, person: &Person, opened: bool, busy: bool, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            let name = RichText::new(&person.name)
                .font(theme::semibold(14.0))
                .color(TEXT);
            let name = egui::Label::new(name).sense(egui::Sense::click());
            if ui
                .add(name)
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                actions.push(Action::OpenPerson(
                    (!opened).then(|| person.username.clone()),
                ));
            }
            let about = person.about();
            for words in [person.line(), about] {
                if !words.is_empty() {
                    ui.label(
                        RichText::new(words)
                            .font(theme::regular(12.5))
                            .color(SUBTEXT),
                    );
                }
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut act = |action| {
                if !busy {
                    actions.push(Action::ActOnPerson(person.username.clone(), action));
                }
            };
            if secondary(ui, person.follow_label()).clicked() {
                act(if person.following {
                    "unfollow"
                } else {
                    "follow"
                });
            }
            if person.follows_you && secondary(ui, "Remove follower").clicked() {
                act("remove");
            }
        });
    });
    ui.add_space(6.0);
}

fn profile_card(ui: &mut Ui, board: &mut Board, profile: &Profile, actions: &mut Vec<Action>) {
    card_title(ui, "Profile", None);
    let busy = board.busy;

    ui.label(
        RichText::new("Picture")
            .font(theme::semibold(14.0))
            .color(TEXT),
    );
    ui.horizontal_wrapped(|ui| {
        if secondary(ui, "Choose a picture…").clicked() && !busy {
            actions.push(Action::ChoosePicture);
        }
        if profile.discord && secondary(ui, "Use Discord's").clicked() && !busy {
            actions.push(Action::Profile("avatar-discord", json!({})));
        }
        if profile.telegram && secondary(ui, "Use Telegram's").clicked() && !busy {
            actions.push(Action::Profile("avatar-telegram", json!({})));
        }
        if board.user.as_ref().is_some_and(|u| u.avatar_url.is_some())
            && secondary(ui, "Remove").clicked()
            && !busy
        {
            actions.push(Action::Profile("avatar-remove", json!({})));
        }
    });
    ui.add_space(12.0);

    field(ui, "Name", &mut board.typed.name, false);
    if primary(
        ui,
        "Save name",
        140.0,
        !busy && !board.typed.name.trim().is_empty(),
    )
    .clicked()
    {
        actions.push(Action::Profile(
            "name",
            json!({ "name": board.typed.name.trim() }),
        ));
    }
    ui.add_space(14.0);

    field(ui, "New email", &mut board.typed.email, false);
    field(ui, "New password", &mut board.typed.password, true);
    field(ui, "The new password again", &mut board.typed.confirm, true);
    proof(ui, board, profile);
    ui.label(
        RichText::new("Changing the email or the password signs out your other devices; this one stays signed in.")
            .font(theme::regular(12.0))
            .color(FAINT),
    );
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let typed = &board.typed;
        if primary(ui, "Change email", 150.0, !busy && typed.email.contains('@')).clicked() {
            actions.push(Action::Profile("email", json!({ "email": typed.email.trim(), "password": typed.current, "code": code_or_none(&typed.code) })));
        }
        if primary(ui, if profile.has_password { "Change password" } else { "Set a password" }, 170.0, !busy && !typed.password.is_empty()).clicked() {
            if typed.password != typed.confirm {
                actions.push(Action::Said("The two passwords are not the same.".into(), true));
            } else {
                actions.push(Action::Profile("password", json!({ "current": typed.current, "password": typed.password, "code": code_or_none(&typed.code) })));
            }
        }
    });
}

fn two_step_card(ui: &mut Ui, board: &mut Board, profile: &Profile, actions: &mut Vec<Action>) {
    card_title(
        ui,
        "Two-step verification",
        Some(if profile.asks_for_code() { "On" } else { "Off" }),
    );
    let busy = board.busy;

    if let Some(codes) = &board.backup_codes {
        ui.label(RichText::new("Your backup codes. Keep them somewhere safe: each works once, and they are not shown again.").color(theme::WARNING));
        ui.label(
            RichText::new(codes.join("   "))
                .font(egui::FontId::monospace(14.0))
                .color(TEXT),
        );
        if secondary(ui, "Copy them").clicked() {
            ui.ctx().copy_text(codes.join("\n"));
        }
        ui.add_space(10.0);
    }

    ui.label(
        RichText::new("Authenticator app")
            .font(theme::semibold(14.0))
            .color(TEXT),
    );
    if let Some((secret, qr)) = board.totp_setup.clone() {
        ui.label(RichText::new("Scan this with your authenticator app, or type the key into it, then enter the code it shows.").color(SUBTEXT));
        if let Some(qr) = &qr {
            ui.add(egui::Image::new(qr).fit_to_exact_size(egui::vec2(180.0, 180.0)));
        }
        ui.label(
            RichText::new(&secret)
                .font(egui::FontId::monospace(13.0))
                .color(TEXT),
        );
        field(ui, "The code it shows", &mut board.typed.code, false);
        if primary(
            ui,
            "Turn on",
            120.0,
            !busy && !board.typed.code.trim().is_empty(),
        )
        .clicked()
        {
            actions.push(Action::Security(
                "totp-confirm",
                json!({ "code": board.typed.code.trim() }),
            ));
        }
    } else if profile.totp {
        ui.label(
            RichText::new("On. Signing in asks for a code from your authenticator.").color(SUBTEXT),
        );
        field(
            ui,
            "A code, to turn it off or for new backup codes",
            &mut board.typed.code,
            false,
        );
        ui.horizontal(|ui| {
            let code = board.typed.code.trim().to_string();
            if secondary(ui, "Turn off").clicked() && !busy {
                actions.push(Action::Security("totp-off", json!({ "code": code })));
            }
            if secondary(ui, "New backup codes").clicked() && !busy {
                actions.push(Action::Security("backup-new", json!({ "code": code })));
            }
        });
    } else if secondary(ui, "Set up an authenticator…").clicked() && !busy {
        actions.push(Action::Security("totp-start", json!({})));
    }
    ui.add_space(12.0);

    ui.label(
        RichText::new("Codes on Telegram")
            .font(theme::semibold(14.0))
            .color(TEXT),
    );
    if !profile.telegram {
        ui.label(RichText::new("Link Telegram to your account on account.noctorium.xyz first, under Ways to sign in.").color(SUBTEXT));
        theme::link(
            ui,
            "Open account.noctorium.xyz",
            "https://account.noctorium.xyz/dashboard",
        );
    } else if profile.telegram_codes {
        ui.label(
            RichText::new("On. Signing in can ask for a code sent to you on Telegram.")
                .color(SUBTEXT),
        );
        if secondary(ui, "Turn off").clicked() && !busy {
            actions.push(Action::Security(
                "telegram-off",
                json!({ "code": board.typed.code.trim() }),
            ));
        }
    } else {
        ui.horizontal(|ui| {
            if secondary(ui, "Send me a code").clicked() && !busy {
                actions.push(Action::Security("telegram-send", json!({})));
            }
            if secondary(ui, "Turn on with that code").clicked() && !busy {
                actions.push(Action::Security(
                    "telegram-on",
                    json!({ "code": board.typed.code.trim() }),
                ));
            }
        });
        if !profile.totp && board.totp_setup.is_none() {
            field(ui, "The code Telegram sent", &mut board.typed.code, false);
        }
    }
}

fn scrobbling_card(ui: &mut Ui, board: &mut Board, actions: &mut Vec<Action>) {
    card_title(
        ui,
        "Scrobbling",
        Some("Every Noctorium signed in scrobbles to these"),
    );
    let busy = board.busy;
    let scrobblers = board.scrobblers.clone().unwrap_or_default();

    ui.label(
        RichText::new("Last.fm")
            .font(theme::semibold(14.0))
            .color(TEXT),
    );
    match scrobblers["lastfm"]["username"].as_str() {
        Some(name) => {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Linked as {name}")).color(SUBTEXT));
                if secondary(ui, "Unlink").clicked() && !busy {
                    actions.push(Action::Unlink("lastfm"));
                }
            });
        }
        None => {
            ui.label(
                RichText::new(
                    "Not linked. Last.fm is linked through its own sign-in page, on the website.",
                )
                .color(SUBTEXT),
            );
            theme::link(
                ui,
                "Link Last.fm on account.noctorium.xyz",
                "https://account.noctorium.xyz/dashboard",
            );
        }
    }
    ui.add_space(10.0);

    ui.label(
        RichText::new("ListenBrainz")
            .font(theme::semibold(14.0))
            .color(TEXT),
    );
    match scrobblers["listenbrainz"]["username"].as_str() {
        Some(name) => {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Linked as {name}")).color(SUBTEXT));
                if secondary(ui, "Unlink").clicked() && !busy {
                    actions.push(Action::Unlink("listenbrainz"));
                }
            });
        }
        None => {
            field(
                ui,
                "Your user token, from listenbrainz.org/settings",
                &mut board.typed.listenbrainz,
                true,
            );
            if primary(
                ui,
                "Link",
                100.0,
                !busy && !board.typed.listenbrainz.trim().is_empty(),
            )
            .clicked()
            {
                actions.push(Action::LinkListenBrainz);
            }
        }
    }
}

fn delete_card(ui: &mut Ui, board: &mut Board, profile: &Profile, actions: &mut Vec<Action>) {
    card_title(ui, "Delete the account", None);
    ui.label(
        RichText::new("Deletes the account, your listening history and statistics, and every sign-in, for good. It cannot be undone.")
            .color(SUBTEXT),
    );
    ui.add_space(6.0);
    field(
        ui,
        &format!("Type \"{DELETE_PHRASE}\" to confirm"),
        &mut board.typed.delete,
        false,
    );
    proof(ui, board, profile);
    let ready = board
        .typed
        .delete
        .trim()
        .eq_ignore_ascii_case(DELETE_PHRASE)
        && !board.busy;
    let button = egui::Button::new(
        RichText::new("Delete my account")
            .font(theme::semibold(15.0))
            .color(theme::ERROR),
    )
    .fill(egui::Color32::TRANSPARENT)
    .stroke(theme::stroke(1.0, theme::ERROR))
    .corner_radius(12)
    .min_size(egui::vec2(180.0, 40.0));
    if ui.add_enabled(ready, button).clicked() {
        let typed = &board.typed;
        actions.push(Action::Profile("delete", json!({ "confirm": typed.delete.trim(), "password": typed.current, "code": code_or_none(&typed.code) })));
    }
}
