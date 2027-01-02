import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter/services.dart';

import 'approve.dart';
import 'desk.dart';
import 'look.dart';
import 'mac.dart';
import 'words.dart';

/// How many decisions of the open conversation wait, in its header.
class Left extends StatelessWidget {
  const Left(this.count, this.onTap, {super.key});
  final int count;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    return Press(
      onTap: onTap,
      label: tr('To do, $count', 'À traiter, $count'),
      child: Container(
        height: 44,
        padding: const EdgeInsets.symmetric(horizontal: 12),
        decoration: BoxDecoration(
          border: Border.all(color: look.line),
          borderRadius: BorderRadius.circular(22),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(CupertinoIcons.tray, size: 19, color: look.ink),
            const SizedBox(width: 6),
            Text('$count', style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600)),
          ],
        ),
      ),
    );
  }
}

/// Older ones are folded in lists, never hidden: a line says how many they are.
bool old(Point own) =>
    DateTime.now().millisecondsSinceEpoch - own.created > const Duration(days: 7).inMilliseconds;

/// What a conversation left to decide, one question at a time. Answers are kept until they leave
/// together, so that the agent goes on only once.
class Beside extends StatefulWidget {
  const Beside({super.key, required this.desk, required this.session, this.first, this.onOpen});
  final Desk desk;
  final String session;

  /// The one to show first.
  final String? first;

  /// Opens the conversation, when it is not the page below.
  final VoidCallback? onOpen;
  @override
  State<Beside> createState() => _BesideState();
}

class _BesideState extends State<Beside> {
  var _busy = false;
  late String? _at = widget.first;

  Map<String, String> get _answers => widget.desk.prepared;

  /// Those that wait. One put aside only comes when it was opened or answered.
  List<Point> get _shown => [
    for (final own in widget.desk.pointsOf(widget.session))
      if (!own.later || own.id == _at || _answers.containsKey(own.id)) own,
  ];

  Future<void> _do(Future<void> Function() work) async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      await work();
      HapticFeedback.mediumImpact();
    } on Refused catch (error) {
      // Answered elsewhere meanwhile.
      if (error.status == 404 || error.status == 409) {
        await widget.desk.refresh();
      } else if (mounted) {
        tell(context, error.message);
      }
    } on Unreachable {
      if (mounted) {
        tell(context, tr('Your Mac did not answer. Try again.', 'Votre Mac n’a pas répondu. Réessayez.'));
      }
    } finally {
      if (mounted) {
        setState(() => _busy = false);
        // Not the page below, when the sheet was closed meanwhile.
        final shown = ModalRoute.of(context)?.isCurrent ?? false;
        if (shown && _shown.isEmpty) Navigator.of(context).pop();
      }
    }
  }

  /// Keeps an answer and goes to the next question without one.
  void _keep(List<Point> points, Point own, String? text) => setState(() {
    if (text == null) {
      widget.desk.prepare(own.id, null);
      _at = own.id;
      return;
    }
    widget.desk.prepare(own.id, text);
    final at = points.indexOf(own);
    final rest = [...points.skip(at + 1), ...points.take(at)];
    _at = rest.where((next) => !_answers.containsKey(next.id)).firstOrNull?.id ?? own.id;
  });

  Future<void> _more(Point own) async {
    final act = await sheet<String>(
      context,
      (context) => Padding(
        padding: const EdgeInsets.fromLTRB(14, 18, 14, 0),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (widget.onOpen != null)
              Wide(
                tr('Open the conversation', 'Ouvrir la conversation'),
                () => Navigator.pop(context, 'open'),
              ),
            if (widget.onOpen != null) const SizedBox(height: 8),
            Wide(
              own.later
                  ? tr('Bring it back now', 'Remettre maintenant')
                  : tr('Ask me again tomorrow', 'Me le redemander demain'),
              () => Navigator.pop(context, 'later'),
            ),
            const SizedBox(height: 8),
            Wide(tr('Stop asking me', 'Ne plus me le demander'), () => Navigator.pop(context, 'drop')),
          ],
        ),
      ),
    );
    if (!mounted) return;
    switch (act) {
      case 'open':
        Navigator.of(context).pop();
        widget.onOpen!();
      case 'later':
        await _do(() async {
          await widget.desk.postpone(own, !own.later);
          _at = null;
        });
      case 'drop':
        await _do(() => widget.desk.settle(own, null));
    }
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: widget.desk,
    builder: (context, _) {
      final look = Look.of(context);
      final points = _shown;
      if (points.isEmpty) return const SizedBox(height: 120);
      final own =
          points.where((own) => own.id == _at).firstOrNull ??
          points.where((own) => !_answers.containsKey(own.id)).firstOrNull ??
          points.first;
      final at = points.indexOf(own);
      // In the order they were raised, which one reply gives by itself.
      final raised = [...points.indexed]
        ..sort((a, b) => a.$2.created != b.$2.created ? a.$2.created.compareTo(b.$2.created) : a.$1 - b.$1);
      final ready = {
        for (final (_, own) in raised)
          if (_answers[own.id] case final String text) own: text,
      };
      final others = points.where((one) => one != own);
      final next = others.where((own) => !_answers.containsKey(own.id)).toList();
      final done = others.where((own) => _answers.containsKey(own.id)).toList();
      Widget step(IconData icon, String name, int to) {
        final there = to >= 0 && to < points.length;
        return Press(
          label: name,
          onTap: there ? () => setState(() => _at = points[to].id) : null,
          child: SizedBox.square(
            dimension: 44,
            child: Icon(icon, size: 19, color: there ? look.ink : look.line),
          ),
        );
      }

      return Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(22, 12, 10, 0),
            child: Row(
              children: [
                Expanded(
                  child: Text(
                    points.length > 1
                        ? tr('${at + 1} of ${points.length}', '${at + 1} sur ${points.length}')
                        : tr('To do', 'À traiter'),
                    style: TextStyle(fontSize: 15, color: look.soft),
                  ),
                ),
                if (points.length > 1) ...[
                  step(CupertinoIcons.chevron_back, tr('Previous', 'Précédente'), at - 1),
                  step(CupertinoIcons.chevron_forward, tr('Next', 'Suivante'), at + 1),
                ],
                Press(
                  label: tr('More', 'Plus'),
                  onTap: _busy ? null : () => _more(own),
                  child: SizedBox.square(
                    dimension: 44,
                    child: Icon(CupertinoIcons.ellipsis, size: 20, color: look.ink),
                  ),
                ),
              ],
            ),
          ),
          Flexible(
            child: ListView(
              key: ValueKey(own.id),
              shrinkWrap: true,
              padding: const EdgeInsets.fromLTRB(22, 4, 22, 8),
              children: [
                ..._question(look, points, own),
                if (next.isNotEmpty) ..._rest(look, tr('Next', 'Ensuite'), next),
                if (done.isNotEmpty) ..._rest(look, tr('Your answers', 'Vos réponses'), done),
              ],
            ),
          ),
          if (ready.isNotEmpty)
            Padding(
              padding: const EdgeInsets.fromLTRB(14, 8, 14, 0),
              child: Wide(
                ready.length == 1
                    ? tr('Send my answer', 'Envoyer ma réponse')
                    : tr('Send my ${ready.length} answers', 'Envoyer mes ${ready.length} réponses'),
                _busy ? null : () => _do(() => widget.desk.settleAll(ready)),
                dark: true,
              ),
            ),
        ],
      );
    },
  );

  List<Widget> _question(Look look, List<Point> points, Point own) {
    final chosen = _answers[own.id];
    final written = chosen != null && !own.options.contains(chosen) ? chosen : null;
    Widget line(
      String text, {
      String? number,
      bool on = false,
      bool soft = false,
      String? end,
      VoidCallback? onTap,
    }) => Semantics(
      selected: on,
      child: Press(
        onTap: _busy ? null : onTap,
        child: Container(
          constraints: const BoxConstraints(minHeight: 54),
          color: on ? look.fill : null,
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
          child: Row(
            children: [
              SizedBox(
                width: 24,
                child: Text(number ?? '', style: TextStyle(fontSize: 15, color: look.soft)),
              ),
              Expanded(
                child: Text(
                  text,
                  style: TextStyle(fontSize: 16, height: 1.3, color: soft ? look.soft : look.ink),
                ),
              ),
              if (on)
                const Padding(
                  padding: EdgeInsets.only(left: 10),
                  child: Icon(CupertinoIcons.checkmark_alt, size: 20, color: Look.green),
                )
              else if (end != null)
                Padding(
                  padding: const EdgeInsets.only(left: 10),
                  child: Text(end, style: TextStyle(fontSize: 14, color: look.soft)),
                ),
            ],
          ),
        ),
      ),
    );
    final lines = [
      for (final (at, option) in own.options.indexed)
        line(
          plain(option),
          number: '${at + 1}',
          on: option == chosen,
          // The first one is what the agent recommends.
          end: at == 0 && own.options.length > 1 ? tr('Advised', 'Conseillé') : null,
          onTap: () => _keep(points, own, option == chosen ? null : option),
        ),
      line(
        written ??
            (own.options.isEmpty
                ? tr('Your answer…', 'Votre réponse…')
                : tr('Another answer…', 'Autre réponse…')),
        on: written != null,
        soft: written == null,
        onTap: () async {
          final text = await ask(context, own.question, 'OK', now: written, keep: true);
          if (text != null && mounted) _keep(points, own, text.isEmpty ? null : text);
        },
      ),
    ];
    return [
      Text(own.question, style: const TextStyle(fontSize: 22, height: 1.25, fontWeight: FontWeight.w700)),
      if (own.context.isNotEmpty)
        Padding(
          padding: const EdgeInsets.only(top: 7),
          child: Text(own.context, style: TextStyle(fontSize: 16, height: 1.4, color: look.soft)),
        ),
      const SizedBox(height: 18),
      Container(
        clipBehavior: Clip.antiAlias,
        decoration: BoxDecoration(borderRadius: BorderRadius.circular(20)),
        foregroundDecoration: BoxDecoration(
          border: Border.all(color: look.line),
          borderRadius: BorderRadius.circular(20),
        ),
        child: Column(
          children: [
            for (final (at, own) in lines.indexed) ...[
              if (at > 0) Container(height: .5, color: look.line),
              own,
            ],
          ],
        ),
      ),
    ];
  }

  List<Widget> _rest(Look look, String name, List<Point> points) => [
    Padding(
      padding: const EdgeInsets.only(top: 20, bottom: 2),
      child: Text(name, style: TextStyle(fontSize: 15, color: look.soft)),
    ),
    for (final own in points) Asked(own, answer: _answers[own.id], onTap: () => setState(() => _at = own.id)),
  ];
}

/// The agent's own mark of what it recommends is said by the line.
String plain(String option) =>
    option.replaceFirst(RegExp(r'\s*\((recommandée?|recommended|conseillé)\)\s*$'), '');

/// A decision in a list: its question, then its answer once it has one.
class Asked extends StatelessWidget {
  const Asked(this.own, {super.key, required this.onTap, this.answer, this.when});
  final Point own;
  final VoidCallback onTap;
  final String? answer, when;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final end = answer == null ? when : plain(answer!);
    return Press(
      onTap: onTap,
      child: ConstrainedBox(
        constraints: const BoxConstraints(minHeight: 46),
        child: Row(
          children: [
            if (answer != null)
              const Padding(
                padding: EdgeInsets.only(right: 8),
                child: Icon(CupertinoIcons.checkmark_alt, size: 18, color: Look.green),
              ),
            Expanded(
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: 8),
                child: Text(
                  own.question,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(fontSize: 16, height: 1.3),
                ),
              ),
            ),
            if (end != null)
              Container(
                constraints: const BoxConstraints(maxWidth: 120),
                padding: const EdgeInsets.only(left: 12),
                child: Text(
                  end,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(fontSize: 15, color: look.soft),
                ),
              ),
          ],
        ),
      ),
    );
  }
}
