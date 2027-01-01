import 'dart:async';

import 'package:flutter/gestures.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:material_ui/material_ui.dart';
import 'package:url_launcher/url_launcher.dart';

import 'look.dart';

void _follow(String address) {
  final link = Uri.tryParse(address);
  if (link != null && (link.isScheme('https') || link.isScheme('http'))) {
    unawaited(launchUrl(link, mode: LaunchMode.externalApplication));
  }
}

/// What the user wrote, as they wrote it, with its links to tap.
class Typed extends StatefulWidget {
  const Typed(this.text, {super.key});
  final String text;

  /// Where the links of a text are, without the punctuation of the sentence after them.
  static List<(int, int)> links(String text) => [
    for (final found in RegExp(r'https?://[^\s<>"`«»“”]+').allMatches(text))
      if (_end(found[0]!) case final end when Uri.tryParse(found[0]!.substring(0, end))?.host.isNotEmpty ?? false)
        (found.start, found.start + end),
  ];

  static int _end(String link) {
    var end = link.length;
    while (end > 0) {
      final last = link[end - 1];
      final open = const {')': '(', ']': '['}[last];
      final own = link.substring(0, end);
      final extra = open != null && last.allMatches(own).length > open.allMatches(own).length;
      if (!extra && !",.;:!?'".contains(last)) break;
      end--;
    }
    return end;
  }

  @override
  State<Typed> createState() => _TypedState();
}

class _TypedState extends State<Typed> {
  final _taps = <TapGestureRecognizer>[];
  late List<InlineSpan> _spans = _read();

  List<InlineSpan> _read() {
    final text = widget.text;
    final spans = <InlineSpan>[];
    var at = 0;
    for (final (start, end) in Typed.links(text)) {
      final link = text.substring(start, end);
      final tap = TapGestureRecognizer()..onTap = () => _follow(link);
      _taps.add(tap);
      spans
        ..add(TextSpan(text: text.substring(at, start)))
        ..add(TextSpan(text: link, style: const TextStyle(color: Look.blue), recognizer: tap));
      at = end;
    }
    return spans..add(TextSpan(text: text.substring(at)));
  }

  void _forget() {
    for (final tap in _taps) {
      tap.dispose();
    }
    _taps.clear();
  }

  @override
  void didUpdateWidget(Typed old) {
    super.didUpdateWidget(old);
    if (old.text == widget.text) return;
    _forget();
    _spans = _read();
  }

  @override
  void dispose() {
    _forget();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => SelectableText.rich(TextSpan(children: _spans));
}

/// A text with the marks of Markdown.
class Said extends StatelessWidget {
  const Said(this.text, {super.key});
  final String text;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final base = TextStyle(fontSize: 17, height: 1.42, letterSpacing: -.3, color: look.ink);
    final title = base.copyWith(fontWeight: FontWeight.w700, height: 1.3);
    final code = TextStyle(fontFamily: 'Menlo', fontSize: 14, height: 1.5, color: look.ink);
    return MarkdownBody(
      data: text,
      selectable: true,
      onTapLink: (_, href, _) {
        _follow(href ?? '');
      },
      // A picture in a reply would be asked from anywhere, which tells who reads it.
      imageBuilder: (_, _, about) => Text(about ?? '', style: base.copyWith(color: look.soft)),
      styleSheet: MarkdownStyleSheet(
        p: base,
        listBullet: base,
        h1: title.copyWith(fontSize: 22),
        h2: title.copyWith(fontSize: 20),
        h3: title.copyWith(fontSize: 18),
        h4: title,
        a: base.copyWith(color: Look.blue),
        code: code.copyWith(backgroundColor: look.fill),
        codeblockPadding: const EdgeInsets.all(14),
        codeblockDecoration: BoxDecoration(color: look.fill, borderRadius: BorderRadius.circular(14)),
        blockquoteDecoration: BoxDecoration(
          border: Border(left: BorderSide(color: look.line, width: 3)),
        ),
        blockquotePadding: const EdgeInsets.only(left: 14),
        tableColumnWidth: const IntrinsicColumnWidth(flex: 1),
        tableBorder: TableBorder.all(color: look.line),
        tableHead: base.copyWith(fontSize: 15, fontWeight: FontWeight.w600),
        tableBody: base.copyWith(fontSize: 15),
        tableCellsPadding: const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
        horizontalRuleDecoration: BoxDecoration(
          border: Border(top: BorderSide(color: look.line)),
        ),
        blockSpacing: 12,
      ),
    );
  }
}
