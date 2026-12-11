#!/usr/bin/env bash
set -e

export PYTHONIOENCODING=utf-8
export PYTHONUTF8=1

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

echo "Installing System Dependencies (FFmpeg & Tkinter)..."
if command -v apt-get &> /dev/null; then
    sudo apt-get update
    sudo apt-get install -y ffmpeg python3-tk
elif command -v dnf &> /dev/null; then
    sudo dnf install -y ffmpeg python3-tkinter
elif command -v pacman &> /dev/null; then
    sudo pacman -S --noconfirm ffmpeg python-tk
fi

echo "===================================================="
echo "Python packages"
echo "===================================================="
echo "Prism keeps its Python packages in an isolated environment at"
echo "  $HOME/.prism/env"
echo "Preparing that environment now. This is a one-time download and can"
echo "take several minutes on a slow connection."
echo "===================================================="

pick_python() {
    local minor version
    for minor in 12 13 14 11 10; do
        if command -v "python3.$minor" >/dev/null 2>&1; then
            echo "python3.$minor"
            return 0
        fi
    done
    if command -v python3 >/dev/null 2>&1; then
        version=$(python3 -c 'import sys; print(f"{sys.version_info[0]}.{sys.version_info[1]}")')
        case "$version" in
            3.10|3.11|3.12|3.13|3.14)
                echo "python3"
                return 0
                ;;
        esac
    fi
    return 1
}

if ! PYTHON_BIN=$(pick_python); then
    echo "ERROR: Prism needs Python 3.10-3.14. Python 3.15 is not yet supported."
    echo "Install a supported interpreter (3.12 recommended) and run this installer again."
    exit 1
fi

echo "Using $("$PYTHON_BIN" --version 2>&1) at $(command -v "$PYTHON_BIN")"
"$PYTHON_BIN" "$SCRIPT_DIR/master_extractor.py" --bootstrap-only

echo
echo "[SUCCESS] Extractor environment ready."
echo "Linux setup complete! Run: python3 master_extractor.py"
