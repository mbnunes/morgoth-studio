PORTNAME=	morgothstudio
DISTVERSIONPREFIX=	v
DISTVERSION=	0.1.5
CATEGORIES=	databases

MAINTAINER=	mutila@gmail.com
COMMENT=	Cross-platform MongoDB GUI
WWW=		https://github.com/mbnunes/morgoth-studio

LICENSE=	APACHE20 MIT
LICENSE_COMB=	dual
LICENSE_FILE_APACHE20=	${WRKSRC}/LICENSE-APACHE
LICENSE_FILE_MIT=	${WRKSRC}/LICENSE-MIT

# winit and glow dlopen() the X11, Wayland, xkbcommon and GL libraries at
# runtime, so they are declared here although the binary does not link them.
LIB_DEPENDS=	libwayland-client.so:graphics/wayland \
		libxkbcommon.so:x11/libxkbcommon

USES=		cargo gl xorg
USE_GITHUB=	yes
GH_ACCOUNT=	mbnunes
GH_PROJECT=	morgoth-studio
USE_GL=		egl gl
USE_XORG=	x11 xcursor xi xrandr

CARGO_INSTALL_PATH=	crates/morgoth-app

# Fixed-size PNGs as well as the SVG: menus (MATE, Xfce, ...) look up 16-48 px
# icons, and some do not fall back to the scalable directory.
ICON_SIZES=	16 32 48 64 128 256 512

PLIST_FILES=	bin/morgothstudio \
		share/applications/morgothstudio.desktop \
		share/icons/hicolor/scalable/apps/morgothstudio.svg
.for s in ${ICON_SIZES}
PLIST_FILES+=	share/icons/hicolor/${s}x${s}/apps/morgothstudio.png
.endfor

post-install:
	${STRIP_CMD} ${STAGEDIR}${PREFIX}/bin/morgothstudio
	@${MKDIR} ${STAGEDIR}${DESKTOPDIR} \
		${STAGEDIR}${PREFIX}/share/icons/hicolor/scalable/apps
	${INSTALL_DATA} ${WRKSRC}/assets/morgothstudio.desktop \
		${STAGEDIR}${DESKTOPDIR}
	${INSTALL_DATA} ${WRKSRC}/assets/morgothstudio.svg \
		${STAGEDIR}${PREFIX}/share/icons/hicolor/scalable/apps/morgothstudio.svg
.for s in ${ICON_SIZES}
	@${MKDIR} ${STAGEDIR}${PREFIX}/share/icons/hicolor/${s}x${s}/apps
	${INSTALL_DATA} ${WRKSRC}/assets/morgothstudio-${s}.png \
		${STAGEDIR}${PREFIX}/share/icons/hicolor/${s}x${s}/apps/morgothstudio.png
.endfor

.include <bsd.port.mk>
