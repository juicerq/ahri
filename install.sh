#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"

if ! command -v gpu-screen-recorder >/dev/null; then
    echo "gpu-screen-recorder não encontrado. Instale antes: sudo pacman -S gpu-screen-recorder" >&2
    exit 1
fi

for tool in ffmpeg ffprobe; do
    if ! command -v "$tool" >/dev/null; then
        echo "$tool não encontrado. Instale antes: sudo pacman -S ffmpeg" >&2
        exit 1
    fi
done

recorder="$HOME/.local/lib/ahri/gpu-screen-recorder"
case "${1:-}" in
    --nvenc)
        if [[ $(uname -m) != x86_64 ]]; then
            echo "O gravador com NVENC requer Linux x86_64." >&2
            exit 1
        fi
        tmp=$(mktemp -d /var/tmp/ahri-nvenc.XXXXXXXX)
        trap 'rm -rf "$tmp"' EXIT
        (
            cd "$tmp"
            curl -fSL --retry 2 -o recorder.AppImage \
                'https://github.com/pkgforge-dev/gpu-screen-recorder-AppImage/releases/download/6.1.7%402026-11-17_1794934265/gpu-screen-recorder-6.1.7-anylinux-x86_64.AppImage'
            echo 'a4da0d14c34dfd5d4a7c12bcc3b9f2a4fc7b37e60c250924326b1bddf4471185  recorder.AppImage' | sha256sum -c -
            chmod +x recorder.AppImage
            ./recorder.AppImage --appimage-extract >/dev/null
            AppDir/shared/bin/gpu-screen-recorder --version
        )
        ;;
    --system-recorder|"") ;;
    *) echo "Uso: ./install.sh [--nvenc|--system-recorder]" >&2; exit 1 ;;
esac

cargo build --release

case "${1:-}" in
    --nvenc) install -Dm755 "$tmp/AppDir/shared/bin/gpu-screen-recorder" "$recorder" ;;
    --system-recorder) rm -f "$recorder" ;;
esac

bin="$HOME/.local/bin/ahri"
apps="$HOME/.local/share/applications"
icons="$HOME/.local/share/icons/hicolor/scalable/apps"
units="$HOME/.config/systemd/user"

install -Dm755 target/release/ahri "$bin"
install -Dm644 assets/icon.svg "$icons/ahri.svg"
install -Dm644 packaging/ahri.service "$units/ahri.service"
mkdir -p "$apps"
cat > "$apps/ahri.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Ahri
Comment=Print e gravação de tela
Exec="$bin"
Icon=ahri
NoDisplay=true
X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2
DESKTOP

kbuildsycoca6 >/dev/null 2>&1 || true
systemctl --user daemon-reload
systemctl --user enable ahri.service
systemctl --user restart ahri.service

sleep 1
if ! systemctl --user is-active --quiet ahri.service; then
    echo "O serviço do ahri não ficou de pé. Veja o motivo com: journalctl --user -u ahri -n 30" >&2
    exit 1
fi

echo "ahri instalado. Win+Shift+S para print, Win+R para gravar."
