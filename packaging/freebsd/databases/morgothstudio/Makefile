PORTNAME=	morgothstudio
DISTVERSIONPREFIX=	v
DISTVERSION=	0.1.3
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

PLIST_FILES=	bin/morgothstudio \
		share/applications/morgothstudio.desktop \
		share/icons/hicolor/256x256/apps/morgothstudio.png \
		share/icons/hicolor/scalable/apps/morgothstudio.svg

post-install:
	${STRIP_CMD} ${STAGEDIR}${PREFIX}/bin/morgothstudio
	@${MKDIR} ${STAGEDIR}${DESKTOPDIR} \
		${STAGEDIR}${PREFIX}/share/icons/hicolor/256x256/apps \
		${STAGEDIR}${PREFIX}/share/icons/hicolor/scalable/apps
	${INSTALL_DATA} ${WRKSRC}/assets/morgothstudio.desktop \
		${STAGEDIR}${DESKTOPDIR}
	${INSTALL_DATA} ${WRKSRC}/assets/morgothstudio-256.png \
		${STAGEDIR}${PREFIX}/share/icons/hicolor/256x256/apps/morgothstudio.png
	${INSTALL_DATA} ${WRKSRC}/assets/morgothstudio.svg \
		${STAGEDIR}${PREFIX}/share/icons/hicolor/scalable/apps/morgothstudio.svg

.include <bsd.port.mk>
