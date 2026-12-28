#!/usr/bin/env bash
# Builds the app and adds it to your applications menu.
#   ./install.sh               install for the current user
#   ./install.sh --uninstall   remove it again
# Set PREFIX to install somewhere other than ~/.local.
set -euo pipefail
cd "$(dirname "$0")"

app=easy-video-cropper
prefix=${PREFIX:-$HOME/.local}
bin=$prefix/bin/$app
desktop=$prefix/share/applications/$app.desktop
icons=$prefix/share/icons/hicolor
svg=$icons/scalable/apps/$app.svg
png=$icons/256x256/apps/$app.png

refresh() {
    update-desktop-database -q "$prefix/share/applications" 2>/dev/null || true
    # Desktops notice new icons when the theme folder's timestamp changes.
    touch "$icons" 2>/dev/null || true
}

if [[ ${1:-} == --uninstall ]]; then
    rm -f "$bin" "$desktop" "$svg" "$png"
    refresh
    echo "Removed $app."
    exit
fi

for tool in ffmpeg ffprobe; do
    command -v "$tool" >/dev/null || echo "Warning: $tool is not installed; the app needs it." >&2
done

cargo build --release --locked
install -Dm755 "target/release/$app" "$bin"
install -Dm644 assets/icon.svg "$svg"
install -Dm644 assets/icon-256.png "$png"
install -d "$(dirname "$desktop")"
# A full path works even if the bin folder isn't on the desktop's PATH.
sed "s|^Exec=$app|Exec=\"$bin\"|" "assets/$app.desktop" >"$desktop"
chmod 644 "$desktop"
refresh
echo "Installed. Look for “Easy Video Cropper” in your applications menu."
