import 'dart:async';
import 'dart:ui';

import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'approve.dart';
import 'desk.dart';
import 'look.dart';
import 'mac.dart';
import 'voice.dart';
import 'words.dart';

String named(Conversation own) =>
    own.title.isEmpty ? tr('New conversation', 'Nouvelle conversation') : own.title;

/// What a conversation is about now, in a line.
String about(Conversation own) {
  final waits = own.waiting.firstOrNull;
  if (waits == null) return own.error ?? own.preview;
  return waits.permission
      ? tr('Asks for your approval', 'Demande votre accord')
      : tr('Asks you a question', 'Vous pose une question');
}

String when(Conversation own) =>
    own.running && own.waiting.isEmpty ? tr('working', 'en cours') : ago(own.updated);

Sign sign(Conversation own) =>
    Sign(waiting: own.waiting.isNotEmpty, running: own.running, unread: own.unread);

/// A conversation in a list. Pressed long, it opens what can be done with it.
class ChatRow extends StatelessWidget {
  const ChatRow(this.desk, this.own, this.onOpen, {super.key, this.project});
  final Desk desk;
  final Conversation own;
  final ValueChanged<String> onOpen;

  /// Said before what it is about, in a list of several projects.
  final String? project;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final soft = TextStyle(fontSize: 15, height: 1.35, letterSpacing: -.2, color: look.soft);
    final under = [?project, if (about(own).isNotEmpty) about(own)].join(' · ');
    return Held(
      onTap: () => onOpen(own.id),
      onHold: (place) => arrange(context, desk, own, place),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 20),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Padding(padding: const EdgeInsets.only(top: 18, right: 12), child: sign(own)),
            Expanded(
              child: Container(
                padding: const EdgeInsets.symmetric(vertical: 10),
                decoration: BoxDecoration(
                  border: Border(bottom: BorderSide(color: look.line, width: .5)),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Row(
                      children: [
                        Expanded(
                          child: Text(
                            named(own),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(fontWeight: FontWeight.w600),
                          ),
                        ),
                        const SizedBox(width: 10),
                        Text(when(own), style: soft),
                      ],
                    ),
                    if (under.isNotEmpty)
                      Text(under, maxLines: 1, overflow: TextOverflow.ellipsis, style: soft),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Something to press, or to hold for more.
class Held extends StatelessWidget {
  const Held({super.key, required this.onTap, required this.onHold, required this.child});
  final VoidCallback onTap;
  final ValueChanged<Rect> onHold;
  final Widget child;

  void _hold(BuildContext context) {
    final box = context.findRenderObject()! as RenderBox;
    HapticFeedback.mediumImpact();
    onHold(box.localToGlobal(Offset.zero) & box.size);
  }

  @override
  Widget build(BuildContext context) => Semantics(
    onLongPress: () => _hold(context),
    child: GestureDetector(
      onLongPress: () => _hold(context),
      child: Press(onTap: onTap, child: child),
    ),
  );
}

enum _Act { pin, rename, share, archive, remove }

/// What can be done with a conversation, beside its row or its button.
Future<void> arrange(
  BuildContext context,
  Desk desk,
  Conversation own,
  Rect place, {
  VoidCallback? onGone,
}) async {
  final act = await showGeneralDialog<_Act>(
    context: context,
    barrierDismissible: true,
    barrierLabel: tr('Close', 'Fermer'),
    barrierColor: Colors.transparent,
    transitionDuration: const Duration(milliseconds: 190),
    transitionBuilder: (_, turn, _, child) => FadeTransition(opacity: turn, child: child),
    pageBuilder: (context, _, _) => _Acts(own, desk.pins.contains(own.id), place),
  );
  if (act == null || !context.mounted) return;
  try {
    switch (act) {
      case _Act.pin:
        desk.pin(own.id);
      case _Act.rename:
        final name = await _rename(context, own.title);
        if (name != null && name != own.title) await desk.rename(own.id, name);
      case _Act.share:
        await Voice.share(written(await desk.messages(own.id), named(own)));
      case _Act.archive:
        await desk.archive(own.id, true);
        onGone?.call();
        if (!context.mounted) return;
        tell(
          context,
          tr('Archived.', 'Archivée.'),
          action: (
            tr('Undo', 'Annuler'),
            () => unawaited(desk.archive(own.id, false).then((_) {}, onError: (_) {})),
          ),
        );
      case _Act.remove:
        if (!await _sure(context, own)) return;
        await desk.remove(own.id);
        onGone?.call();
    }
  } on Refused catch (error) {
    if (context.mounted) tell(context, error.message);
  } on Unreachable {
    if (context.mounted) {
      tell(context, tr('Your Mac did not answer. Try again.', 'Votre Mac n’a pas répondu. Réessayez.'));
    }
  }
}

/// The last messages of a conversation as text.
String written(List<Json> messages, String title) {
  final parts = [title];
  for (final own in messages) {
    if (own['type'] == 'user') parts.add('> ${(own['text'] as String? ?? '').replaceAll('\n', '\n> ')}');
    if (own['type'] == 'assistant') parts.add(said(own));
  }
  return parts.where((own) => own.trim().isNotEmpty).join('\n\n');
}

/// The words of a reply.
String said(Json message) => (message['content'] as List? ?? const <dynamic>[])
    .cast<Json>()
    .where((own) => own['type'] == 'text')
    .map((own) => (own['text'] as String).trim())
    .where((own) => own.isNotEmpty)
    .join('\n\n');

Future<String?> _rename(BuildContext context, String title) async {
  final text = TextEditingController(text: title);
  final name = await showCupertinoDialog<String>(
    context: context,
    barrierDismissible: true,
    builder: (context) => CupertinoAlertDialog(
      title: Text(tr('Rename', 'Renommer')),
      content: Padding(
        padding: const EdgeInsets.only(top: 14),
        child: CupertinoTextField(
          controller: text,
          autofocus: true,
          maxLength: 200,
          clearButtonMode: OverlayVisibilityMode.editing,
          textCapitalization: TextCapitalization.sentences,
          onSubmitted: (own) => Navigator.of(context).pop(own.trim()),
        ),
      ),
      actions: [
        CupertinoDialogAction(
          onPressed: () => Navigator.of(context).pop(),
          child: Text(tr('Cancel', 'Annuler')),
        ),
        CupertinoDialogAction(
          isDefaultAction: true,
          onPressed: () => Navigator.of(context).pop(text.text.trim()),
          child: Text(tr('Rename', 'Renommer')),
        ),
      ],
    ),
  );
  return name == null || name.isEmpty ? null : name;
}

Future<bool> _sure(BuildContext context, Conversation own) async {
  final sure = await showCupertinoDialog<bool>(
    context: context,
    builder: (context) => CupertinoAlertDialog(
      title: Text(tr('Delete “${named(own)}”?', 'Supprimer « ${named(own)} » ?')),
      content: Text(
        tr(
          'It is deleted from your Mac too, and cannot be brought back.',
          'Elle est aussi supprimée de votre Mac, sans retour possible.',
        ),
      ),
      actions: [
        CupertinoDialogAction(
          onPressed: () => Navigator.of(context).pop(false),
          child: Text(tr('Cancel', 'Annuler')),
        ),
        CupertinoDialogAction(
          isDestructiveAction: true,
          onPressed: () => Navigator.of(context).pop(true),
          child: Text(tr('Delete', 'Supprimer')),
        ),
      ],
    ),
  );
  return sure == true && await confirmed(tr('Delete a conversation', 'Supprimer une conversation'));
}

class _Acts extends StatelessWidget {
  const _Acts(this.own, this.pinned, this.place);
  final Conversation own;
  final bool pinned;
  final Rect place;
  static const _width = 280.0, _tall = 48.0;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final size = MediaQuery.sizeOf(context);
    final gap = MediaQuery.paddingOf(context);
    final all = [
      (
        _Act.pin,
        pinned ? CupertinoIcons.pin_slash : CupertinoIcons.pin,
        pinned ? tr('Unpin', 'Désépingler') : tr('Pin', 'Épingler'),
      ),
      (_Act.rename, CupertinoIcons.pencil, tr('Rename', 'Renommer')),
      (_Act.share, CupertinoIcons.share, tr('Share the text', 'Partager le texte')),
      (_Act.archive, CupertinoIcons.archivebox, tr('Archive', 'Archiver')),
      (_Act.remove, CupertinoIcons.trash, tr('Delete', 'Supprimer')),
    ];
    final tall = all.length * _tall + 14;
    final most = size.height - gap.bottom - tall - 12;
    final top = (place.bottom + 8).clamp(gap.top + 8, most);
    final left = place.width < _width ? size.width - _width - 16 : 18.0;
    return Stack(
      children: [
        Positioned.fill(
          child: GestureDetector(
            onTap: () => Navigator.of(context).pop(),
            child: BackdropFilter(
              filter: ImageFilter.blur(sigmaX: 7, sigmaY: 7),
              child: ColoredBox(color: look.paper.withValues(alpha: .45)),
            ),
          ),
        ),
        if (place.width >= _width)
          Positioned(
            left: 18,
            right: 18,
            top: top - 62,
            child: Material(
              color: look.paper,
              elevation: 14,
              shadowColor: const Color(0x55000000),
              borderRadius: BorderRadius.circular(18),
              child: SizedBox(
                height: 54,
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 16),
                  child: Row(
                    children: [
                      sign(own),
                      const SizedBox(width: 11),
                      Expanded(
                        child: Text(
                          named(own),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(fontWeight: FontWeight.w600),
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        Positioned(
          left: left,
          top: top,
          width: _width,
          child: Material(
            color: look.paper,
            elevation: 18,
            shadowColor: const Color(0x55000000),
            borderRadius: BorderRadius.circular(24),
            clipBehavior: Clip.antiAlias,
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 7),
              child: MediaQuery.withClampedTextScaling(
                maxScaleFactor: 1.3,
                child: Column(
                  children: [
                    for (final (act, icon, name) in all)
                      Press(
                        onTap: () => Navigator.of(context).pop(act),
                        child: SizedBox(
                          height: _tall,
                          child: Padding(
                            padding: const EdgeInsets.symmetric(horizontal: 18),
                            child: Row(
                              children: [
                                Icon(icon, size: 20, color: act == _Act.remove ? Look.red : look.ink),
                                const SizedBox(width: 13),
                                Expanded(
                                  child: Text(
                                    name,
                                    style: TextStyle(color: act == _Act.remove ? Look.red : look.ink),
                                  ),
                                ),
                              ],
                            ),
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }
}

/// Said at the top of a list while the Mac is away.
class Away extends StatelessWidget {
  const Away(this.desk, {super.key});
  final Desk desk;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 14, 20, 4),
      child: Container(
        padding: const EdgeInsets.all(18),
        decoration: BoxDecoration(color: look.fill, borderRadius: BorderRadius.circular(22)),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              tr('Your Mac does not answer', 'Votre Mac ne répond pas'),
              style: const TextStyle(fontWeight: FontWeight.w600),
            ),
            const SizedBox(height: 4),
            Text(
              tr(
                'It must be awake, with ArcCode open, and connected to the internet or to the same Wi-Fi as this iPhone.',
                'Il doit être réveillé, avec ArcCode ouvert, et connecté à Internet ou au même Wi-Fi que cet iPhone.',
              ),
              style: TextStyle(fontSize: 15, color: look.soft),
            ),
            Press(
              onTap: desk.retry,
              child: Padding(
                padding: const EdgeInsets.only(top: 12),
                child: Text(
                  tr('Try again', 'Réessayer'),
                  style: const TextStyle(color: Look.blue, fontWeight: FontWeight.w600),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// The name of a group in a list.
class Group extends StatelessWidget {
  const Group(this.text, {super.key});
  final String text;
  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(20, 22, 20, 2),
    child: Semantics(
      header: true,
      child: Text(
        text,
        style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600, color: Look.of(context).soft),
      ),
    ),
  );
}

/// The large name of a page.
class Name extends StatelessWidget {
  const Name(this.text, {super.key});
  final String text;
  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(20, 8, 20, 4),
    child: Semantics(
      header: true,
      child: Text(
        text,
        style: const TextStyle(fontSize: 34, height: 1.2, letterSpacing: -.6, fontWeight: FontWeight.w700),
      ),
    ),
  );
}

/// Said in place of a list that holds nothing.
class Nothing extends StatelessWidget {
  const Nothing(this.text, {super.key});
  final String text;
  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(40, 110, 40, 0),
    child: Text(
      text,
      textAlign: TextAlign.center,
      style: TextStyle(color: Look.of(context).soft),
    ),
  );
}
