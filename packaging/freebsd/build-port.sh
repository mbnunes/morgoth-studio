#!/bin/sh
# Build the FreeBSD port in packaging/freebsd/databases/morgothstudio and its
# package, the same way the ports tree would.
#
#   packaging/freebsd/build-port.sh VERSION OUTDIR
#
# VERSION is the release without the leading "v" (its tag must already be on
# GitHub). OUTDIR receives:
#   morgothstudio-vVERSION-freebsdN-amd64.pkg   the package
#   morgothstudio-port-vVERSION.tar.gz          the finished port (Makefile,
#                                               Makefile.crates, distinfo, ...)
#                                               ready to submit to the ports tree
#
# For a local test before tagging, LOCAL_SOURCE=/path/to/checkout uses that
# working tree instead of downloading the tag from GitHub.
#
# The build dependencies must already be installed (see the release workflow);
# PORTSDIR may point to a ports tree, otherwise only its framework (Mk/,
# Templates/, Keywords/) is fetched into a temporary directory.
set -eu

version=${1:?usage: build-port.sh VERSION OUTDIR}
outdir=${2:?usage: build-port.sh VERSION OUTDIR}
mkdir -p "$outdir"
outdir=$(realpath "$outdir")
here=$(dirname "$(realpath "$0")")
work=$(mktemp -d -t morgoth-port)
trap 'rm -rf "$work"' EXIT

if [ -z "${PORTSDIR:-}" ]; then
	PORTSDIR="$work/ports"
	git clone -q --depth 1 --filter=blob:none --sparse https://github.com/freebsd/freebsd-ports "$PORTSDIR"
	# The framework, plus the dependencies' directories so portlint can check them.
	git -C "$PORTSDIR" sparse-checkout set Mk Templates Keywords \
		graphics/libglvnd graphics/wayland lang/rust x11/libX11 x11/libXcursor \
		x11/libXi x11/libXrandr x11/libxkbcommon
fi
export PORTSDIR

port="$work/morgothstudio"
cp -R "$here/databases/morgothstudio" "$port"
sed -i '' -e "s/^DISTVERSION=.*/DISTVERSION=	$version/" "$port/Makefile"

# Dependencies come from packages, not from the (partial) ports tree.
mk() { make -C "$port" BATCH=yes NO_DEPENDS=yes DISTDIR="$work/distfiles" WRKDIRPREFIX="$work/wrk" "$@"; }

if [ -n "${LOCAL_SOURCE:-}" ]; then
	distfile=$(mk -V DISTFILES | sed 's/:.*//')
	wrksrc=$(basename "$(mk -V WRKSRC)")
	mkdir -p "$work/distfiles" "$work/src"
	(cd "$LOCAL_SOURCE" && git ls-files -co --exclude-standard) | \
		tar -C "$LOCAL_SOURCE" -cf - -T - | (mkdir "$work/src/$wrksrc" && tar -C "$work/src/$wrksrc" -xf -)
	tar -C "$work/src" -czf "$work/distfiles/$distfile" "$wrksrc"
fi

mk makesum
mk cargo-crates | sed -n '/^CARGO_CRATES=/,$p' > "$port/Makefile.crates"
mk clean
mk makesum
mk DEVELOPER=yes stage stage-qa check-plist
mk package
if command -v portlint >/dev/null; then (cd "$port" && portlint -AC 2>/dev/null) || true; fi

abi=$(uname -r | cut -d. -f1)
mkdir -p "$outdir"
cp "$(mk -V WRKDIR)/pkg/$(mk -V PKGNAME).pkg" "$outdir/morgothstudio-v$version-freebsd$abi-amd64.pkg"
mk clean
tar -C "$work" -czf "$outdir/morgothstudio-port-v$version.tar.gz" morgothstudio
ls -l "$outdir"
