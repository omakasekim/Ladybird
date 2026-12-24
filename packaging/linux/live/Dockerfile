# Live GUI harness image: Xvfb and sway + Mesa software rendering (llvmpipe GL, lavapipe Vulkan),
# fonts, xdotool and imagemagick. Ladybird's binaries are bind-mounted at run time.
# Built by packaging/linux/live/run.sh; run with --network none.
FROM debian:trixie-slim
ENV DEBIAN_FRONTEND=noninteractive LANG=C.UTF-8
RUN apt-get update && apt-get install -y --no-install-recommends \
        xvfb xauth x11-utils x11-xserver-utils xdotool xclip imagemagick \
        libvulkan1 mesa-vulkan-drivers libegl1 libegl-mesa0 libgl1-mesa-dri libgles2 \
        vulkan-tools mesa-utils \
        libx11-6 libx11-xcb1 libxcursor1 libxrandr2 libxi6 libxkbcommon0 libxkbcommon-x11-0 \
        libwayland-client0 libwayland-egl1 sway xwayland grim wl-clipboard libxkbcommon-tools dunst \
        fontconfig fonts-dejavu-core fonts-noto-cjk fonts-noto-color-emoji \
        dbus dbus-x11 at-spi2-core \
        ibus ibus-hangul \
        libsixel-bin python3 git zsh bash procps locales ca-certificates \
    && sed -i 's/^# *\(ko_KR.UTF-8\)/\1/; s/^# *\(en_US.UTF-8\)/\1/' /etc/locale.gen && locale-gen \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -m -s /bin/bash lb
USER lb
WORKDIR /home/lb
