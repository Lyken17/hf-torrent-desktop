# Use the active toolchain's default SDK even if a second beta SDK is installed.
export PATH="$HOME/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:$PATH"
if [ -z "${SDKROOT:-}" ]; then
  SDKROOT="$(xcode-select -p)/SDKs/MacOSX.sdk"
  [ -d "$SDKROOT" ] || SDKROOT="$(xcrun --sdk macosx --show-sdk-path)"
  export SDKROOT
fi
export MACOSX_DEPLOYMENT_TARGET=14.0
