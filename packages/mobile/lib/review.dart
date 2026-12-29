import 'dart:async';

import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'approve.dart';
import 'desk.dart';
import 'look.dart';
import 'mac.dart';
import 'rows.dart';
import 'words.dart';

/// A line of a changed file: `+` was added, `-` was taken away, and a gap has no number.
typedef FileLine = ({String kind, int? number, String text});

/// What was done to a file.
class Change {
  Change(Json own)
    : file = own['file'] as String,
      added = (own['additions'] as num? ?? 0).toInt(),
      deleted = (own['deletions'] as num? ?? 0).toInt(),
      lines = read(own['patch'] as String? ?? '');
  final String file;
  final int added, deleted;
  final List<FileLine> lines;

  String get name => file.split('/').last;

  /// The lines of a patch, with the number each has in its file.
  static List<FileLine> read(String patch) {
    final found = <FileLine>[];
    final place = RegExp(r'^@@ -(\d+)(?:,\d+)? \+(\d+)');
    int? before, after;
    for (final line in patch.split('\n')) {
      final start = place.firstMatch(line);
      if (start != null) {
        if (found.isNotEmpty) found.add((kind: ' ', number: null, text: '⋯'));
        before = int.parse(start[1]!);
        after = int.parse(start[2]!);
      } else if (before != null && after != null && line.isNotEmpty) {
        final text = line.substring(1);
        switch (line[0]) {
          case '+':
            found.add((kind: '+', number: after++, text: text));
          case '-':
            found.add((kind: '-', number: before++, text: text));
          case ' ':
            found.add((kind: ' ', number: after++, text: text));
            before++;
          case 'd' || 'i':
            // The head of another file.
            before = after = null;
        }
      }
    }
    return found;
  }
}

const _plus = Color(0xFF1E7D3B), _minus = Look.red;

/// How many lines were added and taken away.
class Count extends StatelessWidget {
  const Count(this.added, this.deleted, {super.key});
  final int added, deleted;

  @override
  Widget build(BuildContext context) {
    final plus = Theme.of(context).brightness == Brightness.dark ? Look.green : _plus;
    return Semantics(
      label: tr('$added added, $deleted removed', '$added ajoutées, $deleted retirées'),
      excludeSemantics: true,
      child: Text.rich(
        TextSpan(
          children: [
            if (added > 0)
              TextSpan(
                text: '+$added',
                style: TextStyle(color: plus),
              ),
            if (added > 0 && deleted > 0) const TextSpan(text: '  '),
            if (deleted > 0)
              TextSpan(
                text: '−$deleted',
                style: const TextStyle(color: _minus),
              ),
          ],
        ),
        style: const TextStyle(fontSize: 15, height: 1.35, fontFeatures: [FontFeature.tabularFigures()]),
      ),
    );
  }
}

String _files(int count) => count == 1
    ? tr('1 file changed', '1 fichier modifié')
    : tr('$count files changed', '$count fichiers modifiés');

int _sum(List<Change> all, int Function(Change) of) => all.fold(0, (sum, own) => sum + of(own));

/// The files the last work changed, under the reply.
class Changed extends StatelessWidget {
  const Changed(this.all, {super.key, required this.onOpen, required this.onUndo});
  final List<Change> all;
  final ValueChanged<int> onOpen;
  final VoidCallback? onUndo;
  static const _few = 5;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    Widget line(Widget child) => Container(
      constraints: const BoxConstraints(minHeight: 44),
      decoration: BoxDecoration(
        border: Border(top: BorderSide(color: look.line, width: .5)),
      ),
      child: child,
    );
    return Container(
      padding: const EdgeInsets.fromLTRB(16, 12, 16, 14),
      decoration: BoxDecoration(
        border: Border.all(color: look.line),
        borderRadius: BorderRadius.circular(22),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(_files(all.length), style: const TextStyle(fontWeight: FontWeight.w600)),
              ),
              Count(_sum(all, (own) => own.added), _sum(all, (own) => own.deleted)),
            ],
          ),
          const SizedBox(height: 8),
          for (final (at, own) in all.take(_few).indexed)
            Press(
              onTap: () => onOpen(at),
              child: line(
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        own.name,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(fontSize: 16),
                      ),
                    ),
                    const SizedBox(width: 10),
                    Count(own.added, own.deleted),
                    const SizedBox(width: 8),
                    Icon(CupertinoIcons.chevron_forward, size: 13, color: look.soft),
                  ],
                ),
              ),
            ),
          if (all.length > _few)
            Press(
              onTap: () => onOpen(_few),
              child: line(
                Align(
                  alignment: Alignment.centerLeft,
                  child: Text(
                    tr('${all.length - _few} more', 'Et ${all.length - _few} de plus'),
                    style: TextStyle(fontSize: 15, color: look.soft),
                  ),
                ),
              ),
            ),
          const SizedBox(height: 10),
          Row(
            children: [
              Expanded(child: Wide(tr('Undo', 'Annuler'), onUndo)),
              const SizedBox(width: 9),
              Expanded(child: Wide(tr('Review', 'Relire'), () => onOpen(0), dark: true)),
            ],
          ),
        ],
      ),
    );
  }
}

/// A line of a file with its number.
class CodeLine extends StatelessWidget {
  const CodeLine(this.number, this.text, {super.key});
  final int? number;
  final String text;

  @override
  Widget build(BuildContext context) => MediaQuery.withClampedTextScaling(
    maxScaleFactor: 1.4,
    child: Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SizedBox(
          width: 40,
          child: SelectionContainer.disabled(
            child: Text(
              number == null ? '' : '$number',
              textAlign: TextAlign.end,
              style: TextStyle(fontFamily: 'Menlo', fontSize: 11, height: 1.8, color: Look.of(context).soft),
            ),
          ),
        ),
        const SizedBox(width: 10),
        Expanded(
          child: Text(
            text.replaceAll('\t', '  '),
            style: const TextStyle(fontFamily: 'Menlo', fontSize: 13, height: 1.55, letterSpacing: 0),
          ),
        ),
      ],
    ),
  );
}

/// The changes to read, line by line, with what the user has to say about them.
class ReviewPage extends StatefulWidget {
  const ReviewPage({super.key, required this.desk, required this.id, required this.changes, this.at = 0});
  final Desk desk;
  final String id;
  final List<Change> changes;
  final int at;
  @override
  State<ReviewPage> createState() => _ReviewPageState();
}

class _ReviewPageState extends State<ReviewPage> {
  final _said = <(int, int), String>{};
  late int _file = widget.at.clamp(0, widget.changes.length - 1);

  /// The line being commented.
  int? _line;
  final _text = TextEditingController();
  String _message = Desk.name('msg');
  bool _busy = false;

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  void _open(int line) {
    if (widget.changes[_file].lines[line].number == null) return;
    setState(() {
      _line = line;
      _text.text = _said[(_file, line)] ?? '';
    });
  }

  void _keep() {
    final text = _text.text.trim();
    setState(() {
      text.isEmpty ? _said.remove((_file, _line)) : _said[(_file, _line!)] = text;
      _line = null;
    });
  }

  Future<void> _tell(String text) async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      await widget.desk.send(widget.id, _message, text, const []);
      _message = Desk.name('msg');
      HapticFeedback.lightImpact();
      if (mounted) Navigator.of(context).pop();
    } on Refused catch (error) {
      if (mounted) tell(context, error.message);
    } on Unreachable {
      if (mounted) {
        tell(context, tr('Your Mac did not answer. Try again.', 'Votre Mac n’a pas répondu. Réessayez.'));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _change() async {
    if (_said.isEmpty) {
      final text = await ask(
        context,
        tr('What should change?', 'Que faut-il changer ?'),
        tr('Send', 'Envoyer'),
      );
      if (text != null && text.isNotEmpty) await _tell(text);
      return;
    }
    final all = _said.keys.toList()..sort((a, b) => a.$1 != b.$1 ? a.$1 - b.$1 : a.$2 - b.$2);
    final lines = [
      for (final own in all)
        _about(widget.changes[own.$1], widget.changes[own.$1].lines[own.$2], _said[own]!),
    ];
    await _tell(
      '${tr('About your last changes:', 'À propos de tes dernières modifications :')}\n\n${lines.join('\n')}',
    );
  }

  static String _about(Change file, FileLine line, String text) {
    final gone = line.kind == '-' ? tr(' (removed)', ' (retirée)') : '';
    return '- `${file.file}`, ${tr('line', 'ligne')} ${line.number}$gone : $text';
  }

  Future<void> _save() async {
    final name = widget.desk.conversation(widget.id);
    final project = widget.desk.project(name?.project ?? '')?.name ?? '';
    final why = tr(
      'Save the changes of $project on GitHub',
      'Enregistrer les modifications de $project sur GitHub',
    );
    if (!widget.desk.mac.demo && !await confirmed(why)) return;
    await _tell(
      tr(
        'Save the changes of this conversation on GitHub: commit only the files you changed for it, with a clear message that follows the rules of the project, then push. If this folder is on no branch, make one with a short name first. Then tell me the branch.',
        'Enregistre les modifications de cette conversation sur GitHub : ne prends que les fichiers que tu as changés pour elle, avec un message clair qui suit les règles du projet, puis pousse. Si ce dossier n’est sur aucune branche, crées-en d’abord une au nom court. Dis-moi ensuite sur quelle branche.',
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final all = widget.changes;
    final own = all[_file];
    return Scaffold(
      body: SafeArea(
        minimum: const EdgeInsets.only(bottom: 12),
        child: Column(
          children: [
            Head(
              tr('Changes', 'Modifications'),
              under:
                  '${_files(all.length)}, +${_sum(all, (own) => own.added)} −${_sum(all, (own) => own.deleted)}',
            ),
            Pills([for (final own in all) own.name], _file, (at) {
              setState(() {
                _file = at;
                _line = null;
              });
            }),
            Container(height: .5, color: Look.of(context).line),
            Expanded(
              child: own.lines.isEmpty
                  ? Nothing(tr('This file cannot be shown here.', 'Ce fichier ne peut pas être affiché ici.'))
                  : ListView.builder(
                      key: ValueKey(_file),
                      padding: const EdgeInsets.symmetric(vertical: 8),
                      itemCount: own.lines.length,
                      itemBuilder: (context, at) => _row(context, own.lines[at], at),
                    ),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 10, 16, 0),
              child: Column(
                children: [
                  Wide(
                    _said.isEmpty
                        ? tr('Ask for a change', 'Demander un changement')
                        : tr('Send my comments (${_said.length})', 'Envoyer mes remarques (${_said.length})'),
                    _busy ? null : _change,
                  ),
                  const SizedBox(height: 9),
                  Wide(tr('Save on GitHub', 'Enregistrer sur GitHub'), _busy ? null : _save, dark: true),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _row(BuildContext context, FileLine line, int at) {
    final look = Look.of(context);
    final dark = Theme.of(context).brightness == Brightness.dark;
    final color = switch (line.kind) {
      '+' => dark ? const Color(0xFF173322) : const Color(0xFFE6F4EA),
      '-' => dark ? const Color(0xFF3A1D1B) : const Color(0xFFFCEBE9),
      _ => null,
    };
    final said = _said[(_file, at)];
    final kind = switch (line.kind) {
      '+' => tr('added', 'ajoutée'),
      '-' => tr('removed', 'retirée'),
      _ => null,
    };
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Semantics(
          button: true,
          hint: tr('Comment', 'Commenter'),
          value: kind,
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: () => _open(at),
            child: Container(
              color: color,
              constraints: const BoxConstraints(minHeight: 28),
              padding: const EdgeInsets.fromLTRB(0, 3, 14, 3),
              child: CodeLine(line.number, line.text),
            ),
          ),
        ),
        if (_line == at)
          _card(look, line, [
            CupertinoTextField.borderless(
              controller: _text,
              autofocus: true,
              minLines: 1,
              maxLines: 6,
              padding: const EdgeInsets.symmetric(vertical: 6),
              textCapitalization: TextCapitalization.sentences,
              placeholder: tr('What do you think of it?', 'Qu’en pensez-vous ?'),
              placeholderStyle: TextStyle(color: look.soft),
              style: TextStyle(fontSize: 16, height: 1.35, color: look.ink),
            ),
            const SizedBox(height: 6),
            Row(
              mainAxisAlignment: MainAxisAlignment.end,
              children: [
                Pill(tr('Cancel', 'Annuler'), onTap: () => setState(() => _line = null)),
                const SizedBox(width: 8),
                Pill(tr('Add', 'Ajouter'), onTap: _keep, on: true),
              ],
            ),
          ])
        else if (said != null)
          Press(
            onTap: () => _open(at),
            child: _card(look, line, [Text(said, style: const TextStyle(fontSize: 16, height: 1.35))]),
          ),
      ],
    );
  }

  Widget _card(Look look, FileLine line, List<Widget> children) => Container(
    margin: const EdgeInsets.fromLTRB(50, 6, 16, 10),
    padding: const EdgeInsets.fromLTRB(14, 10, 12, 12),
    decoration: BoxDecoration(
      color: look.paper,
      border: Border.all(color: look.line),
      borderRadius: BorderRadius.circular(18),
      boxShadow: const [BoxShadow(color: Color(0x14000000), blurRadius: 16, offset: Offset(0, 4))],
    ),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          tr('Line ${line.number}', 'Ligne ${line.number}'),
          style: TextStyle(fontSize: 13, height: 1.4, color: look.soft),
        ),
        ...children,
      ],
    ),
  );
}
