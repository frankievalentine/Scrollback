## Install

**macOS** (Apple silicon and Intel): download the `macos.zip`, unzip it and move
Scrollback to Applications. It is not yet signed with an Apple Developer ID, so
macOS blocks it the first time. Clear that in Terminal, then open it as usual:

```sh
xattr -dr com.apple.quarantine /Applications/Scrollback.app
```

Or try to open it, then go to System Settings → Privacy & Security and choose
Open Anyway.

**Windows**: run the `setup.exe`. If SmartScreen warns about an unrecognized
app, choose More info, then Run anyway.

**Debian and Ubuntu**: `sudo apt install ./scrollback_*_amd64.deb`

**Other Linux**: unpack the `linux-x86_64.tar.gz` and run `./install.sh`.

