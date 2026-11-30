import 'package:material_ui/material_ui.dart';

import '../core/core_api.dart';

/// Visual skins. Each has a light and dark variant.
enum Skin {
  modern('Modern'),

  /// Retro-inspired: glossy blue title bars, compact lists, square-ish bubbles.
  classic('Classic');

  const Skin(this.label);
  final String label;
}

/// App-specific colours that Material's ColorScheme doesn't cover.
@immutable
class MsvPalette extends ThemeExtension<MsvPalette> {
  const MsvPalette({
    required this.mine,
    required this.onMine,
    required this.theirs,
    required this.onTheirs,
    required this.headerGradient,
    required this.onHeader,
    required this.active,
    required this.idle,
    required this.busy,
    required this.offline,
    required this.mention,
    required this.bubbleRadius,
  });

  final Color mine, onMine, theirs, onTheirs;
  final List<Color> headerGradient;
  final Color onHeader;
  final Color active, idle, busy, offline;
  final Color mention;
  final double bubbleRadius;

  static MsvPalette of(BuildContext context) =>
      Theme.of(context).extension<MsvPalette>() ?? _modernLight;

  Color presence(PresenceView p) {
    if (p.overall == OverallPresence.offline) return offline;
    if (p.busy) return busy;
    return p.overall == OverallPresence.active ? active : idle;
  }

  @override
  MsvPalette copyWith() => this;

  @override
  MsvPalette lerp(MsvPalette? other, double t) {
    if (other == null) return this;
    Color c(Color a, Color b) => Color.lerp(a, b, t)!;
    return MsvPalette(
      mine: c(mine, other.mine),
      onMine: c(onMine, other.onMine),
      theirs: c(theirs, other.theirs),
      onTheirs: c(onTheirs, other.onTheirs),
      headerGradient: [
        c(headerGradient[0], other.headerGradient[0]),
        c(headerGradient[1], other.headerGradient[1]),
      ],
      onHeader: c(onHeader, other.onHeader),
      active: c(active, other.active),
      idle: c(idle, other.idle),
      busy: c(busy, other.busy),
      offline: c(offline, other.offline),
      mention: c(mention, other.mention),
      bubbleRadius: bubbleRadius + (other.bubbleRadius - bubbleRadius) * t,
    );
  }
}

const _green = Color(0xFF2EB84B), _amber = Color(0xFFF2A91C), _red = Color(0xFFD93B3B);

const _modernLight = MsvPalette(
  mine: Color(0xFF4F6BED),
  onMine: Colors.white,
  theirs: Color(0xFFEEF0F5),
  onTheirs: Color(0xFF1B1D24),
  headerGradient: [Color(0xFFF6F7FB), Color(0xFFF6F7FB)],
  onHeader: Color(0xFF1B1D24),
  active: _green,
  idle: _amber,
  busy: _red,
  offline: Color(0xFF8A8F98),
  mention: Color(0x334F6BED),
  bubbleRadius: 18,
);

const _modernDark = MsvPalette(
  mine: Color(0xFF5B74F0),
  onMine: Colors.white,
  theirs: Color(0xFF2A2D36),
  onTheirs: Color(0xFFE7E9F0),
  headerGradient: [Color(0xFF1C1E25), Color(0xFF1C1E25)],
  onHeader: Color(0xFFE7E9F0),
  active: _green,
  idle: _amber,
  busy: Color(0xFFEF5350),
  offline: Color(0xFF6B707A),
  mention: Color(0x555B74F0),
  bubbleRadius: 18,
);

const _classicLight = MsvPalette(
  mine: Color(0xFFDCE9FB),
  onMine: Color(0xFF0B2A5B),
  theirs: Colors.white,
  onTheirs: Color(0xFF1A1A1A),
  headerGradient: [Color(0xFF3A7BD5), Color(0xFF8CC2F5)],
  onHeader: Colors.white,
  active: Color(0xFF34A853),
  idle: Color(0xFFF4B400),
  busy: Color(0xFFD93025),
  offline: Color(0xFF9AA0A6),
  mention: Color(0x55FFD54F),
  bubbleRadius: 6,
);

const _classicDark = MsvPalette(
  mine: Color(0xFF1E3A66),
  onMine: Color(0xFFE3EEFF),
  theirs: Color(0xFF15233A),
  onTheirs: Color(0xFFDCE6F5),
  headerGradient: [Color(0xFF0E2A57), Color(0xFF2456A0)],
  onHeader: Colors.white,
  active: Color(0xFF4CC26A),
  idle: Color(0xFFF4B400),
  busy: Color(0xFFEF5350),
  offline: Color(0xFF6B7A90),
  mention: Color(0x55FFD54F),
  bubbleRadius: 6,
);

ThemeData buildTheme(Skin skin, Brightness brightness) {
  final dark = brightness == Brightness.dark;
  final palette = switch ((skin, dark)) {
    (Skin.modern, false) => _modernLight,
    (Skin.modern, true) => _modernDark,
    (Skin.classic, false) => _classicLight,
    (Skin.classic, true) => _classicDark,
  };
  final seed = skin == Skin.classic ? const Color(0xFF2A6BD1) : const Color(0xFF4F6BED);
  var scheme = ColorScheme.fromSeed(seedColor: seed, brightness: brightness);
  if (skin == Skin.classic) {
    scheme = scheme.copyWith(
      surface: dark ? const Color(0xFF0B1628) : const Color(0xFFF3F7FD),
      primary: dark ? const Color(0xFF8CB8F5) : const Color(0xFF2456A0),
    );
  }
  final classic = skin == Skin.classic;
  return ThemeData(
    colorScheme: scheme,
    brightness: brightness,
    visualDensity: classic ? VisualDensity.compact : VisualDensity.standard,
    fontFamilyFallback: classic ? const ['Tahoma', 'Verdana', 'Segoe UI'] : null,
    extensions: [palette],
    appBarTheme: AppBarTheme(
      backgroundColor: classic ? palette.headerGradient.first : null,
      foregroundColor: classic ? palette.onHeader : null,
      centerTitle: false,
    ),
    listTileTheme: ListTileThemeData(dense: classic),
    cardTheme: CardThemeData(
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(classic ? 4 : 12)),
    ),
    tooltipTheme: const TooltipThemeData(waitDuration: Duration(milliseconds: 500)),
  );
}

/// Header with the skin's gradient (flat on Modern).
class SkinHeader extends StatelessWidget {
  const SkinHeader({super.key, required this.child, this.padding = const EdgeInsets.all(12)});

  final Widget child;
  final EdgeInsetsGeometry padding;

  @override
  Widget build(BuildContext context) {
    final p = MsvPalette.of(context);
    return DecoratedBox(
      decoration: BoxDecoration(
        gradient: LinearGradient(
          colors: p.headerGradient,
          begin: Alignment.topLeft,
          end: Alignment.bottomRight,
        ),
      ),
      child: DefaultTextStyle.merge(
        style: TextStyle(color: p.onHeader),
        child: IconTheme.merge(
          data: IconThemeData(color: p.onHeader),
          child: Padding(padding: padding, child: child),
        ),
      ),
    );
  }
}
