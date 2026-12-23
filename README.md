# Noctorium Account

Your Noctorium account in its own window, on Windows, macOS and Linux. It does what
[account.noctorium.xyz](https://account.noctorium.xyz) does, without a browser:

- **Profile**
  - Your picture: choose one from a file, use Discord's or Telegram's, or remove it.
  - Your name.
  - Your email.
  - Your password. You can set one for an account made with Discord or Telegram.
- **Two-step verification**
  - Set up an authenticator app from its QR code, and get backup codes.
  - Turn the authenticator off, or make new backup codes.
  - Turn codes on Telegram on or off.
- **Scrobbling**: see the Last.fm and ListenBrainz accounts linked to your Noctorium account (every signed-in
  Noctorium scrobbles to them), link ListenBrainz with its token, or unlink either.
- **Delete the account**, after typing "delete my account", your password and a two-step code.

Changing your email or password signs out your other devices, as on the website. This window gets the new sign-in
back from the service, so it stays signed in.

## Signing in

You can sign in three ways:

- In the browser, with Discord, Telegram or email. You allow it on the page that opens.
- With your email and password.
- By making a new account.

If two-step verification is on, it asks for the code.

## What the website still does

Some things need the service's own page, so this window links to account.noctorium.xyz for them:

- linking Discord or Telegram as ways to sign in;
- linking Last.fm, which goes through Last.fm's sign-in page.

## Where it keeps things

| | Windows | macOS | Linux |
| --- | --- | --- | --- |
| The sign-in | Credential Manager | the login Keychain | `sign-in.json` in the settings folder, readable only by you |
| Settings | `%APPDATA%\Noctorium Account` | `~/Library/Application Support/Noctorium Account` | `~/.config/noctorium-account` |

If the system's keyring can't be reached, the sign-in is kept in a file only you can read, and the window says so.
`NOCTORIUM_ACCOUNT_HOME` keeps everything in one folder instead, to try it without touching those places.
`NOCTORIUM_SERVICE_URL` points it at another copy of the service.

## Building

```bash
cargo run                     # the window
cargo test                    # the tests
NOCTORIUM_RENDER_TO=out cargo test --lib -- --ignored the_account_page_drawn   # a picture of the account page
```

The Linux build needs the X11 and Wayland development libraries listed in `.github/workflows/ci.yml`.

## License

GPL-3.0, as the rest of Noctorium.
