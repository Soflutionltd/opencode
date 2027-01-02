import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:material_ui/material_ui.dart';

import 'words.dart';

class Look extends ThemeExtension<Look> {
  const Look(this.ink, this.soft, this.paper, this.fill, this.line);
  final Color ink, soft, paper, fill, line;

  static const day = Look(
    Color(0xFF1C1C1E),
    Color(0xFF6E6E73),
    Color(0xFFFFFFFF),
    Color(0xFFF2F2F4),
    Color(0xFFE6E6E9),
  );
  static const night = Look(
    Color(0xFFF2F2F4),
    Color(0xFF9E9EA4),
    Color(0xFF121214),
    Color(0xFF232326),
    Color(0xFF313135),
  );
  static const yellow = Color(0xFFC9902B);
  static const blue = Color(0xFF2F5BEA);
  static const green = Color(0xFF2E9E4F);
  static const red = Color(0xFFC0392B);

  /// Behind cards, and the cards.
  Color get back => this == night ? paper : const Color(0xFFF5F5F7);
  Color get card => this == night ? fill : paper;

  static Look of(BuildContext context) => Theme.of(context).extension<Look>()!;

  static ThemeData theme(Brightness brightness) {
    final own = brightness == Brightness.dark ? night : day;
    return ThemeData(
      brightness: brightness,
      platform: TargetPlatform.iOS,
      scaffoldBackgroundColor: own.paper,
      splashFactory: NoSplash.splashFactory,
      highlightColor: Colors.transparent,
      colorScheme: ColorScheme.fromSeed(
        seedColor: blue,
        brightness: brightness,
        surface: own.paper,
        onSurface: own.ink,
      ),
      textSelectionTheme: const TextSelectionThemeData(cursorColor: blue),
      extensions: [own],
      textTheme: Typography.blackCupertino
          .apply(bodyColor: own.ink, displayColor: own.ink)
          .copyWith(bodyMedium: TextStyle(fontSize: 17, height: 1.4, letterSpacing: -.3, color: own.ink)),
    );
  }

  @override
  Look copyWith() => this;
  @override
  Look lerp(Look? other, double t) => t < .5 ? this : other ?? this;
}

/// Something to press, which fades under the finger.
class Press extends StatefulWidget {
  const Press({super.key, required this.onTap, required this.child, this.label});
  final VoidCallback? onTap;
  final Widget child;
  final String? label;
  @override
  State<Press> createState() => _PressState();
}

class _PressState extends State<Press> {
  bool _down = false;
  void _set(bool down) => setState(() => _down = down);

  @override
  Widget build(BuildContext context) => Semantics(
    button: true,
    enabled: widget.onTap != null,
    label: widget.label,
    child: GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: widget.onTap,
      onTapDown: widget.onTap == null ? null : (_) => _set(true),
      onTapUp: (_) => _set(false),
      onTapCancel: () => _set(false),
      child: AnimatedOpacity(
        duration: const Duration(milliseconds: 90),
        opacity: _down ? .55 : 1,
        child: widget.child,
      ),
    ),
  );
}

/// A round button with a symbol, as large as a finger.
class Round extends StatelessWidget {
  const Round(this.icon, this.label, this.onTap, {super.key, this.dark = false, this.size = 44});
  final IconData icon;
  final String label;
  final VoidCallback? onTap;
  final bool dark;
  final double size;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    return Press(
      onTap: onTap,
      label: label,
      child: AnimatedOpacity(
        duration: const Duration(milliseconds: 120),
        opacity: onTap == null ? .3 : 1,
        child: Container(
          width: size,
          height: size,
          decoration: BoxDecoration(
            shape: BoxShape.circle,
            color: dark ? look.ink : look.paper,
            border: dark ? null : Border.all(color: look.line),
          ),
          child: Icon(icon, size: 21, color: dark ? look.paper : look.ink),
        ),
      ),
    );
  }
}

class Wide extends StatelessWidget {
  const Wide(this.text, this.onTap, {super.key, this.dark = false, this.icon});
  final String text;
  final VoidCallback? onTap;
  final bool dark;
  final IconData? icon;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final ink = dark ? look.paper : look.ink;
    return Press(
      onTap: onTap,
      child: Opacity(
        opacity: onTap == null ? .4 : 1,
        child: Container(
          constraints: const BoxConstraints(minHeight: 52),
          padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 10),
          decoration: BoxDecoration(
            color: dark ? look.ink : look.fill,
            borderRadius: BorderRadius.circular(26),
          ),
          child: Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              if (icon != null) ...[Icon(icon, size: 21, color: ink), const SizedBox(width: 9)],
              Flexible(
                child: Text(
                  text,
                  textAlign: TextAlign.center,
                  style: TextStyle(color: ink, fontWeight: FontWeight.w600),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// A small choice among others.
class Pill extends StatelessWidget {
  const Pill(this.text, {super.key, required this.onTap, this.on = false, this.icon});
  final String text;
  final VoidCallback? onTap;
  final bool on;
  final IconData? icon;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final ink = on ? look.paper : look.ink;
    return Semantics(
      selected: on,
      child: Press(
        onTap: onTap,
        child: Container(
          constraints: const BoxConstraints(minHeight: 40),
          padding: const EdgeInsets.symmetric(horizontal: 15, vertical: 8),
          decoration: BoxDecoration(
            color: on ? look.ink : look.fill,
            borderRadius: BorderRadius.circular(20),
          ),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (icon != null) ...[Icon(icon, size: 17, color: ink), const SizedBox(width: 7)],
              Flexible(
                child: Text(
                  text,
                  style: TextStyle(fontSize: 15, height: 1.3, fontWeight: FontWeight.w500, color: ink),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Pages side by side, the one on the screen darker.
class Pills extends StatelessWidget {
  const Pills(this.names, this.now, this.onTap, {super.key});
  final List<String> names;
  final int now;
  final ValueChanged<int> onTap;

  @override
  Widget build(BuildContext context) => Align(
    alignment: Alignment.centerLeft,
    child: SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      padding: const EdgeInsets.fromLTRB(16, 6, 16, 10),
      child: Row(
        children: [
          for (final (at, name) in names.indexed)
            Padding(
              padding: const EdgeInsets.only(right: 7),
              child: Pill(name, on: at == now, onTap: () => onTap(at)),
            ),
        ],
      ),
    ),
  );
}

/// Lines that belong together.
class Block extends StatelessWidget {
  const Block({super.key, required this.children, this.color});
  final List<Widget> children;
  final Color? color;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 16),
      decoration: BoxDecoration(color: color ?? look.fill, borderRadius: BorderRadius.circular(22)),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          for (final (at, own) in children.indexed) ...[
            if (at > 0) Container(height: .5, color: look.line),
            own,
          ],
        ],
      ),
    );
  }
}

/// Yellow waits for the user, blue is finished and unread, a square that turns works.
class Sign extends StatelessWidget {
  const Sign({super.key, this.waiting = false, this.running = false, this.unread = false});
  final bool waiting, running, unread;

  @override
  Widget build(BuildContext context) {
    if (!waiting && running) {
      if (!unread) return const Working();
      // Working again does not hide a reply still to read.
      return const Stack(
        clipBehavior: Clip.none,
        children: [
          Working(),
          Positioned(top: -5, right: -6, child: _Dot(Look.blue, 7)),
        ],
      );
    }
    final color = waiting
        ? Look.yellow
        : unread
        ? Look.blue
        : Colors.transparent;
    return _Dot(color, 9);
  }
}

class _Dot extends StatelessWidget {
  const _Dot(this.color, this.size);
  final Color color;
  final double size;

  @override
  Widget build(BuildContext context) => Container(
    width: size,
    height: size,
    decoration: BoxDecoration(color: color, shape: BoxShape.circle),
  );
}

class Working extends StatefulWidget {
  const Working({super.key});
  @override
  State<Working> createState() => _WorkingState();
}

class _WorkingState extends State<Working> with SingleTickerProviderStateMixin {
  late final _turn = AnimationController(vsync: this, duration: const Duration(milliseconds: 1600));

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    MediaQuery.disableAnimationsOf(context) ? _turn.stop() : _turn.repeat();
  }

  @override
  void dispose() {
    _turn.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => RepaintBoundary(
    child: RotationTransition(
      turns: CurvedAnimation(parent: _turn, curve: Curves.easeInOut),
      child: Container(
        width: 9,
        height: 9,
        decoration: BoxDecoration(color: Look.of(context).soft, borderRadius: BorderRadius.circular(2)),
      ),
    ),
  );
}

/// The top of a page: a round button, a title, and one more button.
class Head extends StatelessWidget {
  const Head(this.title, {super.key, this.under, this.closes = false, this.after, this.before});
  final String title;
  final String? under;
  final bool closes;
  final Widget? after;

  /// Instead of the button that goes back.
  final Widget? before;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(16, 8, 16, 8),
    child: Row(
      children: [
        before ??
            Round(
              closes ? CupertinoIcons.xmark : CupertinoIcons.chevron_back,
              closes ? tr('Close', 'Fermer') : tr('Back', 'Retour'),
              () => Navigator.of(context).pop(),
            ),
        Expanded(
          child: Column(
            children: [
              Text(
                title,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(fontWeight: FontWeight.w600, height: 1.25),
              ),
              if (under != null)
                Text(under!, style: TextStyle(fontSize: 13, height: 1.25, color: Look.of(context).soft)),
            ],
          ),
        ),
        after ?? const SizedBox(width: 44),
      ],
    ),
  );
}

void tell(BuildContext context, String text, {(String, VoidCallback)? action}) {
  final look = Look.of(context);
  ScaffoldMessenger.of(context)
    ..clearSnackBars()
    ..showSnackBar(
      SnackBar(
        behavior: SnackBarBehavior.floating,
        elevation: 0,
        backgroundColor: look.ink,
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(18)),
        content: Text(text, style: TextStyle(color: look.paper, fontSize: 15)),
        action: action == null
            ? null
            : SnackBarAction(label: action.$1, textColor: look.paper, onPressed: action.$2),
      ),
    );
}

/// Makes sure of something that takes away.
Future<bool> agree(BuildContext context, String title, String about, String action) async {
  final sure = await showCupertinoDialog<bool>(
    context: context,
    builder: (context) => CupertinoAlertDialog(
      title: Text(title),
      content: Text(about),
      actions: [
        CupertinoDialogAction(
          onPressed: () => Navigator.of(context).pop(false),
          child: Text(tr('Cancel', 'Annuler')),
        ),
        CupertinoDialogAction(
          isDestructiveAction: true,
          onPressed: () => Navigator.of(context).pop(true),
          child: Text(action),
        ),
      ],
    ),
  );
  return sure == true;
}

/// One of several, each with its name and what it does. Null when none was taken.
Future<T?> choose<T>(BuildContext context, String name, T now, List<(T, String, String)> all) => sheet<T>(
  context,
  (context) => Column(
    mainAxisSize: MainAxisSize.min,
    children: [
      Head(name, closes: true),
      Flexible(
        child: SingleChildScrollView(
          padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
          child: Block(
            children: [
              for (final (own, title, about) in all)
                Semantics(
                  selected: own == now,
                  child: Press(
                    onTap: () => Navigator.of(context).pop(own),
                    child: ConstrainedBox(
                      constraints: const BoxConstraints(minHeight: 52),
                      child: Padding(
                        padding: const EdgeInsets.symmetric(vertical: 11),
                        child: Row(
                          children: [
                            Expanded(
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: [
                                  Text(title, style: const TextStyle(fontWeight: FontWeight.w600)),
                                  if (about.isNotEmpty)
                                    Text(
                                      about,
                                      style: TextStyle(
                                        fontSize: 15,
                                        height: 1.35,
                                        color: Look.of(context).soft,
                                      ),
                                    ),
                                ],
                              ),
                            ),
                            if (own == now) const Icon(CupertinoIcons.checkmark, size: 18),
                          ],
                        ),
                      ),
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
    ],
  ),
);

/// A sheet from the bottom, with the round corners of the phone.
Future<T?> sheet<T>(BuildContext context, WidgetBuilder builder) => showModalBottomSheet<T>(
  context: context,
  isScrollControlled: true,
  useSafeArea: true,
  backgroundColor: Colors.transparent,
  builder: (context) => Padding(
    padding: EdgeInsets.fromLTRB(8, 8, 8, 8 + MediaQuery.viewInsetsOf(context).bottom),
    child: Material(
      color: Look.of(context).paper,
      borderRadius: BorderRadius.circular(40),
      clipBehavior: Clip.antiAlias,
      child: SafeArea(top: false, minimum: const EdgeInsets.only(bottom: 14), child: builder(context)),
    ),
  ),
);
