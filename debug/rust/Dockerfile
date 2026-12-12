# Linux verification image for the gensystray 3 Rust tray backends (SNI and XEmbed).
# Arch Linux, like most users. The source is mounted at run time (see run.sh), not copied.
FROM archlinux:latest

# --disable-sandbox: pacman's seccomp sandbox fails under amd64 emulation (Apple Silicon hosts)
RUN pacman -Syu --disable-sandbox --noconfirm --needed \
        rust gcc pkgconf gtk3 \
        dbus python-gobject \
        xorg-server-xvfb xorg-xwininfo xorg-xprop xdotool stalonetray imagemagick ttf-dejavu \
        procps-ng \
    && pacman -Scc --disable-sandbox --noconfirm

ENV CARGO_HOME=/cargo CARGO_TARGET_DIR=/target
WORKDIR /src
