# Vigil branding

Vigil uses a graphite and violet palette for the web dashboard, the compact
Windows monitor and Settings. The palette is Vigil’s interpretation of the
Versyx Digital product direction and can be reused across product surfaces.

## Colour tokens

| Role | Dark value | Use |
|---|---|---|
| Canvas | `#101014` | Page and window background |
| Surface | `#18181E` | Panels and window chrome |
| Elevated | `#202027` | Fields, tracks and secondary controls |
| Hover | `#25252E` | Interactive surfaces |
| Border | `#2C2C35` | Outlines and dividers |
| Text | `#E4E4E7` | Headings, values and body text |
| Secondary text | `#A1A1AA` | Labels and supporting copy |
| Muted text | `#92929D` | Lower-emphasis details |
| Violet | `#8B5CF6` | Primary actions and enabled toggles |
| Violet highlight | `#A78BFA` | Chart strokes and selection emphasis |
| Violet selection | `#282037` | Selected controls |
| Healthy | `#34D399` | Connected, serving and online |
| Warning | `#EAB54F` | Elevated utilisation and slow services |
| Critical | `#F87171` | Critical utilisation, offline and failed |
| Information | `#60A5FA` | Informational feedback |

The light theme uses a `#F2F2F4` canvas, pale surfaces and darker ink.
**Auto** mode resolves dynamically to Dark or Light from Windows'
`AppsUseLightTheme` (and `prefers-color-scheme` in standalone browsers), using
the `circle-half-stroke` icon with violet selection emphasis.
Windows’ caption bars share the dark graphite surface in both themes.
Use flat surfaces and fine dividers. Reserve the violet selection fill
for selected controls and keep labels legible over interactive states.

## Identity and type

The Vigil mark keeps its isometric V geometry in violet. It appears
in the dashboard, Windows title bars, tray icon and favicon. The
dashboard’s window title bars use the mark and controls, and the native
Settings window adds the **Settings** label.

Montserrat sets interface text, Lato Light sets prominent readings, and
IBM Plex Mono sets technical labels and figures. Use tabular figures
where values update in place. Keep labels, units and values close to
the data they describe. Hardware icons use neutral tones.

The compact layout keeps one card per reading. Settings groups controls
by task and uses a quiet tab strip. Show focus and selection where
someone acts, with restrained transitions and reduced-motion support.

## Telemetry and status

Use violet for normal metric traces and meters. Utilisation gauges,
meters and high readings take amber or red when their metric reaches its
warning or critical threshold. Thresholds are inclusive and configured
per metric in [settings.json](../README.md#configuration). The defaults
are 80% and 95% for CPU, memory and disk, and 85% and 95% for GPU.

Network throughput and disk I/O are rates. Their paired charts use
distinct violet treatments and direction or series labels. Temperatures
use green when normal and amber or red inclusively at the configured
`temp_thresholds` (defaults: CPU 75/90 °C, GPU 80/92 °C, drive 55/65 °C),
always evaluated in canonical °C before optional `°F` display conversion;
service checks use their own status colours. In the 36 px horizontal HUD
strip, CPU, GPU and RAM carry subtle 2 px coloured utilisation underline
bars beneath their readouts (violet, amber, or red matching their band) for
peripheral-vision spike detection at zero extra horizontal width, and an
auto-hiding circular alert / degraded-service indicator dot appears beside
the right controls only when an alert is active or a service probe is slow
or offline. Preserve the green
connection indicator while readings arrive. The browser navbar labels
its connection state. The WebView2 title bar shows the coloured dot with
a tooltip and status text available to assistive technology.

## Implementation

- Dashboard themes and type tokens are in [web/src/assets](src/assets).
  Chart and usage components use the shared palette.
- The native windows share [ui/common.slint](../ui/common.slint).
  [ui/logo.slint](../ui/logo.slint), the [dashboard mark](logo.svg) and
  the [shared Windows icon and favicon](public/favicon.ico) use the same
  violet faces.
- [Dashboard architecture](../docs/the-dashboard.md) covers the layouts,
  connection state and settings flow.
