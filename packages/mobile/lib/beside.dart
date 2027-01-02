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

/// What the open conversation left to decide. Answers are chosen one by one, then leave together,
/// so that the agent goes on only once.
class Beside extends StatefulWidget {
  const Beside({super.key, required this.desk, required this.session});
  final Desk desk;
  final String session;
  @override
  State<Beside> createState() => _BesideState();
}

class _BesideState extends State<Beside> {
  var _busy = false;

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
        if (shown && widget.desk.pointsOf(widget.session).isEmpty) Navigator.of(context).pop();
      }
    }
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: widget.desk,
    builder: (context, _) {
      final look = Look.of(context);
      final points = widget.desk.pointsOf(widget.session);
      // In the order they were raised, which one reply gives by itself.
      final raised = [...points.indexed]
        ..sort((a, b) => a.$2.created != b.$2.created ? a.$2.created.compareTo(b.$2.created) : a.$1 - b.$1);
      final ready = {
        for (final (_, own) in raised)
          if (widget.desk.prepared[own.id] case final String text) own: text,
      };
      final said = ready.length == 1
          ? tr('1 answer ready', '1 réponse prête')
          : tr('${ready.length} answers ready', '${ready.length} réponses prêtes');
      return Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(22, 24, 22, 4),
            child: Text(
              tr('To do', 'À traiter'),
              style: const TextStyle(fontSize: 22, height: 1.25, fontWeight: FontWeight.w700),
            ),
          ),
          Flexible(
            child: ListView.separated(
              shrinkWrap: true,
              padding: const EdgeInsets.symmetric(horizontal: 22),
              itemCount: points.length,
              separatorBuilder: (_, _) => Container(height: .5, color: look.line),
              itemBuilder: (_, at) => _point(look, points[at]),
            ),
          ),
          if (ready.isNotEmpty)
            Container(
              padding: const EdgeInsets.fromLTRB(22, 12, 14, 0),
              decoration: BoxDecoration(
                border: Border(top: BorderSide(color: look.line, width: .5)),
              ),
              child: Row(
                children: [
                  Expanded(
                    child: Text(said, style: TextStyle(fontSize: 15, color: look.soft)),
                  ),
                  Pill(
                    ready.length == 1 ? tr('Send', 'Envoyer') : tr('Send together', 'Envoyer ensemble'),
                    on: true,
                    onTap: _busy ? null : () => _do(() => widget.desk.settleAll(ready)),
                  ),
                ],
              ),
            ),
        ],
      );
    },
  );

  Widget _point(Look look, Point own) {
    final answers = widget.desk.prepared;
    final chosen = answers[own.id];
    final written = chosen != null && !own.options.contains(chosen) ? chosen : null;
    void keep(String? text) => setState(() {
      text == null ? answers.remove(own.id) : answers[own.id] = text;
    });
    return Padding(
      key: ValueKey(own.id),
      padding: const EdgeInsets.symmetric(vertical: 14),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(own.question, style: const TextStyle(fontWeight: FontWeight.w600, height: 1.3)),
          if (own.context.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text(own.context, style: TextStyle(fontSize: 15, height: 1.35, color: look.soft)),
            ),
          const SizedBox(height: 11),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              for (final option in own.options)
                Pill(
                  option,
                  on: option == chosen,
                  onTap: _busy ? null : () => keep(option == chosen ? null : option),
                ),
              Pill(
                written ?? tr('Another answer', 'Autre réponse'),
                on: written != null,
                onTap: _busy
                    ? null
                    : () async {
                        final text = await ask(context, own.question, 'OK', now: written);
                        if (text != null && mounted) keep(text.isEmpty ? null : text);
                      },
              ),
              Pill(
                tr('Remove', 'Retirer'),
                onTap: _busy ? null : () => _do(() => widget.desk.settle(own, null)),
              ),
            ],
          ),
        ],
      ),
    );
  }
}
