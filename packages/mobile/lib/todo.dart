import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter/services.dart';

import 'approve.dart';
import 'desk.dart';
import 'form.dart';
import 'look.dart';
import 'mac.dart';
import 'rows.dart';
import 'words.dart';

/// All that waits for the user: what holds an agent back, what they have to decide, then the
/// replies not read yet.
class TodoList extends StatefulWidget {
  const TodoList({super.key, required this.desk, required this.onOpen, required this.padding});
  final Desk desk;
  final ValueChanged<String> onOpen;
  final EdgeInsets padding;
  @override
  State<TodoList> createState() => _TodoListState();
}

class _TodoListState extends State<TodoList> {
  final _busy = <String>{};

  Desk get _desk => widget.desk;

  Future<void> _do(String id, Future<void> Function() work) async {
    if (!_busy.add(id)) return;
    setState(() {});
    try {
      await work();
      HapticFeedback.mediumImpact();
    } on Refused catch (error) {
      // Answered elsewhere meanwhile.
      if (error.status == 404 || error.status == 409) {
        await _desk.refresh();
      } else if (mounted) {
        tell(context, error.message);
      }
    } on Unreachable {
      if (mounted) {
        tell(context, tr('Your Mac did not answer. Try again.', 'Votre Mac n’a pas répondu. Réessayez.'));
      }
    } finally {
      _busy.remove(id);
      if (mounted) setState(() {});
    }
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final waiting = _desk.conversations.where((own) => own.waiting.isNotEmpty).toList();
    final unread = _desk.conversations
        .where((own) => own.unread && !own.running && own.waiting.isEmpty)
        .toList();
    final points = [..._desk.points.where((own) => !own.later), ..._desk.points.where((own) => own.later)];
    final none = waiting.isEmpty && unread.isEmpty && points.isEmpty;
    return ListView(
      padding: widget.padding,
      children: [
        Name(tr('To do', 'À traiter')),
        if (_desk.line == Line.lost) Away(_desk),
        if (!_desk.loaded && _desk.line != Line.lost)
          const Padding(padding: EdgeInsets.only(top: 110), child: CupertinoActivityIndicator()),
        if (_desk.loaded && none) Nothing(tr('Nothing waits for you.', 'Rien ne vous attend.')),
        for (final own in waiting) _asks(look, own),
        if (points.isNotEmpty) Group(tr('To decide', 'À décider')),
        for (final own in points) _decide(look, own),
        if (unread.isNotEmpty) Group(tr('To read', 'À lire')),
        for (final own in unread)
          ChatRow(
            _desk,
            own,
            widget.onOpen,
            project: _desk.project(own.project)?.name,
            key: ValueKey(own.id),
          ),
      ],
    );
  }

  Widget _card(Look look, String key, VoidCallback? onTap, List<Widget> children) => Padding(
    key: ValueKey(key),
    padding: const EdgeInsets.fromLTRB(20, 8, 20, 4),
    child: Press(
      onTap: onTap,
      child: Container(
        padding: const EdgeInsets.fromLTRB(16, 13, 16, 14),
        decoration: BoxDecoration(
          border: Border.all(color: look.line),
          borderRadius: BorderRadius.circular(22),
        ),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: children),
      ),
    ),
  );

  Widget _asks(Look look, Conversation own) {
    final waits = own.waiting.first;
    final project = _desk.project(own.project)?.name;
    final (why, asked) = split(waits.text);
    final soft = TextStyle(fontSize: 15, height: 1.35, color: look.soft);
    final options = (waits.field?['options'] as List? ?? const <dynamic>[]).cast<Json>();
    final busy = _busy.contains(waits.id);
    return _card(look, own.id, () => widget.onOpen(own.id), [
      Row(
        children: [
          const Sign(waiting: true),
          const SizedBox(width: 9),
          Expanded(
            child: Text(
              named(own),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(fontWeight: FontWeight.w600),
            ),
          ),
          const SizedBox(width: 10),
          Text(ago(own.updated), style: soft),
        ],
      ),
      if (project != null) Text(project, style: soft),
      const SizedBox(height: 6),
      if (waits.permission)
        Text(
          waits.text.isEmpty ? about(own) : waits.text,
          maxLines: 3,
          overflow: TextOverflow.ellipsis,
          style: const TextStyle(fontFamily: 'Menlo', fontSize: 14, height: 1.4),
        )
      else ...[
        if (why != null) Text(why, maxLines: 5, overflow: TextOverflow.ellipsis, style: soft),
        Text(asked, style: const TextStyle(fontSize: 16, height: 1.35)),
      ],
      const SizedBox(height: 12),
      if (waits.permission)
        Row(
          children: [
            Expanded(
              child: Wide(
                tr('Refuse', 'Refuser'),
                busy
                    ? null
                    : () => _do(waits.id, () async {
                        await _desk.decide({'id': waits.id, 'sessionID': waits.session}, 'reject');
                        await _desk.refresh();
                      }),
              ),
            ),
            const SizedBox(width: 10),
            Expanded(
              // What is allowed is read whole first.
              child: Wide(tr('See and allow', 'Voir et autoriser'), () => widget.onOpen(own.id), dark: true),
            ),
          ],
        )
      else if (options.isNotEmpty)
        Wrap(
          spacing: 8,
          runSpacing: 8,
          children: [
            for (final option in options)
              Pill(
                option['label'] as String? ?? option['value'] as String,
                onTap: busy
                    ? null
                    : () => _do(waits.id, () async {
                        await _desk.answer(
                          {'id': waits.id, 'sessionID': waits.session},
                          {waits.field!['key'] as String: option['value']},
                        );
                        await _desk.refresh();
                      }),
              ),
            Pill(tr('Another answer', 'Autre réponse'), onTap: () => widget.onOpen(own.id)),
          ],
        )
      else
        Wide(tr('Answer', 'Répondre'), () => widget.onOpen(own.id), dark: true),
    ]);
  }

  Widget _decide(Look look, Point own) {
    final soft = TextStyle(fontSize: 15, height: 1.35, color: look.soft);
    final busy = _busy.contains(own.id);
    return _card(look, own.id, null, [
      Text(own.question, style: const TextStyle(fontWeight: FontWeight.w600, height: 1.3)),
      if (own.context.isNotEmpty)
        Padding(
          padding: const EdgeInsets.only(top: 5),
          child: Text(own.context, style: soft),
        ),
      Press(
        onTap: () => widget.onOpen(own.session),
        child: Padding(
          padding: const EdgeInsets.symmetric(vertical: 9),
          child: Row(
            children: [
              Icon(CupertinoIcons.chat_bubble, size: 16, color: look.soft),
              const SizedBox(width: 7),
              Expanded(
                child: Text(
                  own.title.isEmpty ? tr('Conversation', 'Conversation') : own.title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: soft,
                ),
              ),
              Icon(CupertinoIcons.chevron_forward, size: 14, color: look.soft),
            ],
          ),
        ),
      ),
      Wrap(
        spacing: 8,
        runSpacing: 8,
        children: [
          for (final (at, option) in own.options.indexed)
            Pill(
              option,
              on: at == 0,
              onTap: busy ? null : () => _do(own.id, () => _desk.settle(own, option)),
            ),
          Pill(tr('Another answer', 'Autre réponse'), onTap: busy ? null : () => _write(own)),
          Pill(
            tr('Remove', 'Retirer'),
            onTap: busy ? null : () => _do(own.id, () => _desk.settle(own, null)),
          ),
        ],
      ),
    ]);
  }

  Future<void> _write(Point own) async {
    final text = await ask(context, own.question, tr('Send', 'Envoyer'));
    if (text != null && text.isNotEmpty) await _do(own.id, () => _desk.settle(own, text));
  }
}
