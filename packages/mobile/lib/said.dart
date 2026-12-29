import 'dart:async';

import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:material_ui/material_ui.dart';
import 'package:url_launcher/url_launcher.dart';

import 'look.dart';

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
        final link = Uri.tryParse(href ?? '');
        if (link != null && (link.isScheme('https') || link.isScheme('http'))) {
          unawaited(launchUrl(link, mode: LaunchMode.externalApplication));
        }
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
