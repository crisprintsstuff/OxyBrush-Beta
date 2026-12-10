# RFC 0083 · Discord Rich Presence

**Status** · Desktop Beta

Enable **Discord Rich Presence** in **Settings > General** to show
“Sculpting in OxyBrush Beta” while using the app. The preference starts
off. Activity visibility follows the user's Discord settings.

Use OxyBrush Beta's public Application ID and the `oxybrush_beta` art
asset. The activity fields are fixed. Project data, filenames, paths,
account information and usage statistics stay in OxyBrush.

The desktop app connects only to the local Discord IPC endpoint, using a
Unix socket on Linux and macOS or a named pipe on Windows. Discord's
desktop client publishes the status. A background worker retries if the
client is closed, waits for Discord's READY event, and clears the activity
when disabled or on orderly exit. Automated screenshots leave presence off.

The Linux Flatpak exposes the individual Discord sockets used by the native
and Flatpak Discord clients. The browser build omits the desktop preference.

[Discord RPC over IPC](https://docs.discord.com/developers/topics/rpc#rpc-over-ipc)
· [Discord Rich Presence without authentication](https://docs.discord.com/developers/discord-social-sdk/development-guides/setting-rich-presence#rich-presence-without-authentication)
