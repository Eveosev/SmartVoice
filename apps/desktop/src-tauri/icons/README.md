# icons

The mark is `apps/desktop/public/logo.svg`: a white wave on a rounded square. Bundle images here are rasterized from that file. In the app the square uses the theme accent (`#C2410C` in light, `#7CB342` in dark).

`trayTemplate.png` (18×35, @1x) and `trayTemplate@2x.png` (36×69, @2x) are the menu-bar template: the same wave, black on transparent, about 18pt tall. The tray loads the @2x bitmap and marks it `icon_as_template`, so macOS tints it for light and dark bars.
