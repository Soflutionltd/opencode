import 'dart:async';
import 'dart:io';

import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

import 'approve.dart';
import 'beside.dart';
import 'composer.dart';
import 'desk.dart';
import 'form.dart';
import 'look.dart';
import 'mac.dart';
import 'models.dart';
import 'review.dart';
import 'rows.dart';
import 'said.dart';
import 'voice.dart';
import 'words.dart';

/// How a chat that is erased is called.
String unkept() => tr('Chat not kept', 'Chat non conservé');

class ChatPage extends StatefulWidget {
  const ChatPage({
    super.key,
    required this.desk,
    required this.id,
    this.menu,
    this.onGone,
    this.passing = false,
  });
  final Desk desk;
  final String id;

  /// Opens the menu, where the page has nothing to go back to.
  final VoidCallback? menu;

  /// The conversation was put away.
  final VoidCallback? onGone;

  /// It is erased when the page closes.
  final bool passing;
  @override
  State<ChatPage> createState() => _ChatPageState();
}

/// A message on its way, shown until the Mac has it.
class _Sent {
  _Sent(this.id, this.text, this.images);
  final String id, text;
  final List<File> images;
  bool failed = false;
}

class _ChatPageState extends State<ChatPage> {
  final _draft = Draft();
  bool _expandedMissions = false;
  final _more = GlobalKey();

  /// Answers to what this conversation left to decide, until they are sent.
  final _ready = <String, String>{};
  final _open = <String>{};
  final _sent = <_Sent>[];
  late final StreamSubscription<String> _touched;
  Timer? _soon;
  List<Json>? _messages;

  /// What the agent has not read yet.
  List<Json> _pending = const [];
  String? _aside;

  /// The files its last work changed, and the message that work answers.
  List<Change> _changes = const [];
  String? _changed;

  /// The model the user just took, until the Mac says it too.
  Choice? _taken;
  Json? _asked;
  String? _askedFor;
  bool _loading = false, _stale = false, _gone = false;

  Desk get _desk => widget.desk;
  Conversation? get _own => _desk.conversation(widget.id);

  @override
  void initState() {
    super.initState();
    _touched = _desk.touched.listen((sid) {
      if (sid.isEmpty) return unawaited(_load());
      if (sid != widget.id) return;
      // A reply that comes in tells it many times a second.
      _soon ??= Timer(const Duration(milliseconds: 300), () {
        _soon = null;
        _load();
      });
    });
    _desk.addListener(_follow);
    _load();
    _follow();
    unawaited(_desk.learn(_own?.directory));
  }

  @override
  void dispose() {
    _touched.cancel();
    _desk.removeListener(_follow);
    _soon?.cancel();
    _draft.dispose();
    unawaited(Voice.hush());
    super.dispose();
  }

  void _follow() {
    final own = _own;
    if (own != null && own.unread) {
      unawaited(_desk.seen(own).then((_) {}, onError: (_) {}));
    }
    if (own?.running == true) _changed = '';
    if (own?.running == false) unawaited(_count());
    if (Choice.of(own?.model) == _taken) _taken = null;
    final waits = own?.waiting.firstOrNull;
    final key = waits == null ? null : '${waits.session} ${waits.id} ${waits.permission}';
    if (key != _askedFor) {
      _askedFor = key;
      _asked = null;
      if (waits != null) {
        unawaited(_ask(waits, key));
      }
    }
    if (mounted) setState(() {});
  }

  Future<void> _ask(Waiting waits, String? key) async {
    try {
      final found = await _desk.asked(waits);
      if (!mounted || key != _askedFor) return;
      final asked = found
          .where((item) => item['id'] == waits.id && item['sessionID'] == waits.session)
          .firstOrNull;
      if (asked == null) {
        _askedFor = null;
        return;
      }
      setState(() => _asked = {...asked, 'permission': waits.permission});
    } on Exception {
      if (mounted && key == _askedFor) _askedFor = null;
    }
  }

  Future<void> _load() async {
    if (_loading) {
      _stale = true;
      return;
    }
    _loading = true;
    try {
      final (messages, pending) = await (
        _desk.messages(widget.id),
        // The Mac may not tell them, when its ArcCode is older than the one here.
        _desk.pending(widget.id).onError<Refused>((_, _) => const []),
      ).wait;
      if (!mounted) return;
      final known = {...messages.map((own) => own['id']), ...pending.map((own) => own['id'])};
      setState(() {
        _messages = messages;
        _pending = pending;
        _sent.removeWhere((own) => known.contains(own.id));
      });
      unawaited(_count());
    } on Refused catch (error) {
      if (mounted && error.status == 404) setState(() => _gone = true);
    } on Unreachable {
      // The first page says it.
    } finally {
      _loading = false;
    }
    if (_stale && mounted) {
      _stale = false;
      await _load();
    }
  }

  /// The messages that were not taken back.
  List<Json> get _shown {
    final all = _messages ?? const <Json>[];
    final at = all.indexWhere((own) => own['id'] == _own?.revert);
    return at < 0 ? all : all.sublist(0, at);
  }

  /// Asks for the files once the agent is done, and once for each answer.
  Future<void> _count() async {
    final own = _own;
    if (own == null || own.chat || own.running) return;
    final last = _shown.lastOrNull;
    // The Mac still tells what was taken back.
    final none = own.revert != null || last?['type'] == 'user';
    final key = none ? null : last?['id'] as String?;
    if (key == _changed) return;
    _changed = key;
    if (key == null) return setState(() => _changes = const []);
    try {
      final found = await _desk.changes(widget.id);
      if (mounted && _changed == key) setState(() => _changes = [...found.map(Change.new)]);
    } on Refused {
      // Without a history of the files, there is nothing to show.
      if (mounted) setState(() => _changes = const []);
    } on Unreachable {
      _changed = null;
    }
  }

  /// The first message the last work answers.
  String? get _asking {
    final all = _shown;
    final last = all.lastIndexWhere((own) => own['type'] == 'user');
    if (last < 0) return null;
    final idle = all.sublist(0, last).lastIndexWhere((own) => own['type'] == 'idle');
    return all.skip(idle + 1).firstWhere((own) => own['type'] == 'user')['id'] as String;
  }

  Future<void> _undo() async {
    final from = _asking;
    if (from == null) return;
    final sure = await agree(
      context,
      tr('Undo these changes?', 'Annuler ces modifications ?'),
      tr(
        'The files go back to what they were before your last message. You can bring the changes back.',
        'Les fichiers reviennent à leur état d’avant votre dernier message. Vous pourrez les rétablir.',
      ),
      tr('Undo', 'Annuler les modifications'),
    );
    if (!sure) return;
    final text = _shown.firstWhere((own) => own['id'] == from)['text'] as String? ?? '';
    await _do(() async {
      await _desk.takeBack(widget.id, from);
      // To be written another way.
      if (mounted && _draft.empty) _draft.text.text = _undone = text;
    });
  }

  /// The message that was taken back, as it was put in the text field.
  String? _undone;

  Future<void> _redo() => _do(() async {
    await _desk.giveBack(widget.id);
    if (mounted && _draft.text.text == _undone) _draft.clear();
  });

  Future<void> _do(Future<void> Function() work) async {
    try {
      await work();
    } on Refused catch (error) {
      if (mounted) tell(context, error.message);
    } on Unreachable {
      if (mounted) tell(context, tr('Your Mac did not answer.', 'Votre Mac n’a pas répondu.'));
    }
  }

  void _review([int at = 0]) => unawaited(
    Navigator.of(context).push(
      CupertinoPageRoute<void>(
        builder: (_) => ReviewPage(desk: _desk, id: widget.id, changes: _changes, at: at),
      ),
    ),
  );

  Future<void> _send([_Sent? again]) async {
    await _draft.mic.stop();
    if (!mounted) return;
    if (again == null && _draft.empty) return;
    if (again == null && _draft.sideQuestion) {
      final words = _draft.words;
      final question = words.substring(4).trim();
      if (question.isEmpty || _draft.images.isNotEmpty) {
        tell(
          context,
          tr(
            'After /btw, enter a question without images.',
            'Après /btw, saisissez une question sans image.',
          ),
        );
        return;
      }
      if (_aside != null) {
        tell(context, tr('A side question is already running.', 'Une question parallèle est déjà en cours.'));
        return;
      }
      _aside = words;
      try {
        await _do(() async {
          final answer = await _desk.aside(widget.id, question);
          if (!mounted) return;
          if (answer.trim().isEmpty) {
            tell(context, tr('No answer received.', 'Aucune réponse reçue.'));
            return;
          }
          if (_draft.words == words && _draft.images.isEmpty) _draft.clear();
          await showCupertinoDialog<void>(
            context: context,
            useRootNavigator: false,
            builder: (context) => CupertinoAlertDialog(
              title: Text(question),
              content: Text(answer),
              actions: [
                CupertinoDialogAction(
                  onPressed: () => Navigator.pop(context),
                  child: Text(tr('Close', 'Fermer')),
                ),
              ],
            ),
          );
        });
      } finally {
        _aside = null;
      }
      return;
    }
    final sent = again ?? _Sent(Desk.name('msg'), _draft.words, [..._draft.images]);
    setState(() {
      sent.failed = false;
      if (again == null) {
        _sent.add(sent);
        _draft.clear();
      }
    });
    HapticFeedback.lightImpact();
    try {
      await _desk.send(
        widget.id,
        sent.id,
        sent.text,
        sent.images,
        queue: _own?.running == true && _own!.waiting.isEmpty,
      );
      await _desk.refresh();
      await _desk.follow(widget.id);
    } on Exception catch (error) {
      if (!mounted) return;
      setState(() => sent.failed = true);
      if (error is Refused) tell(context, error.message);
    }
  }

  Future<void> _stop() async {
    HapticFeedback.lightImpact();
    try {
      await _desk.stop(widget.id);
    } on Exception {
      if (mounted) tell(context, tr('Your Mac did not answer.', 'Votre Mac n’a pas répondu.'));
    }
  }

  Choice? get _model => _taken ?? Choice.of(_own?.model);

  Future<void> _pick() async {
    final before = _taken;
    final own = await pickModel(context, _desk, _own?.directory, _model);
    if (own == null || !mounted) return;
    setState(() => _taken = own);
    try {
      await _desk.model(widget.id, own.json);
      if (mounted && _own?.passing == false) _desk.choose('lastModel', own.json);
    } on Exception catch (error) {
      if (!mounted) return;
      setState(() => _taken = before);
      tell(
        context,
        error is Refused ? error.message : tr('Your Mac did not answer.', 'Votre Mac n’a pas répondu.'),
      );
    }
  }

  /// Takes back a message that waits, to write it again when `edits`.
  Future<void> _withdraw(Json own, bool edits) async {
    final id = own['id'] as String;
    try {
      await _desk.withdraw(widget.id, id);
      final (messages, pending) = await (_desk.messages(widget.id), _desk.pending(widget.id)).wait;
      if (!mounted) return;
      setState(() {
        _messages = messages;
        _pending = pending;
      });
      if (messages.any((own) => own['id'] == id)) {
        tell(context, tr('The agent already read it.', 'L’agent l’a déjà lu.'));
      } else if (edits) {
        final text = (own['payload'] as Json)['text'] as String;
        _draft.write(_draft.words.isEmpty ? text : '$text\n\n${_draft.words}');
      }
    } on ParallelWaitError {
      // Taken back all the same: the page says it when the Mac answers again.
    } on Refused catch (error) {
      if (mounted) tell(context, error.message);
    } on Unreachable {
      if (mounted) tell(context, tr('Your Mac did not answer.', 'Votre Mac n’a pas répondu.'));
    }
  }

  void _arrange() {
    final own = _own;
    if (own == null) return;
    final box = _more.currentContext!.findRenderObject()! as RenderBox;
    unawaited(
      arrange(
        context,
        _desk,
        own,
        box.localToGlobal(Offset.zero) & box.size,
        onGone: () => widget.onGone == null ? Navigator.of(context).pop() : widget.onGone!(),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final own = _own;
    final asked = _asked;
    final project = _desk.project(own?.project ?? '')?.name;
    final title = own?.title ?? '';
    final points = own == null ? const <Point>[] : _desk.pointsOf(own.id);
    final count = points.where((point) => !point.later).length;
    return Scaffold(
      body: SafeArea(
        bottom: false,
        child: Column(
          children: [
            Head(
              widget.passing
                  ? unkept()
                  : title.isEmpty
                  ? tr('New conversation', 'Nouvelle conversation')
                  : title,
              under: project,
              closes: widget.passing,
              before: widget.menu == null
                  ? null
                  : Round(CupertinoIcons.line_horizontal_3, tr('Menu', 'Menu'), widget.menu),
              after: widget.passing
                  ? null
                  : Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        if (own != null && count > 0) ...[
                          Left(
                            count,
                            () => unawaited(
                              sheet<void>(
                                context,
                                (_) => Beside(desk: _desk, session: own.id, ready: _ready),
                              ),
                            ),
                          ),
                          const SizedBox(width: 8),
                        ],
                        Round(
                          CupertinoIcons.ellipsis,
                          tr('More', 'Plus'),
                          own == null ? null : _arrange,
                          key: _more,
                        ),
                      ],
                    ),
            ),
            Expanded(child: _talk(own, asked)),
            if (own != null && !own.chat && !widget.passing && own.missions.isNotEmpty) _missions(own),
            if (_desk.line == Line.lost)
              Padding(
                padding: const EdgeInsets.all(8),
                child: Text(
                  tr('Your Mac does not answer', 'Votre Mac ne répond pas'),
                  style: TextStyle(fontSize: 15, color: Look.of(context).soft),
                ),
              ),
            if (asked == null)
              _composer(own)
            else if (asked['permission'] == true)
              Approve(key: ValueKey(asked['id']), desk: _desk, request: asked, why: _why(asked))
            else
              Answer(key: ValueKey(asked['id']), desk: _desk, form: asked),
          ],
        ),
      ),
    );
  }

  Widget _missions(Conversation root) {
    final look = Look.of(context);
    final count = root.missions.length;
    final needs = root.missions.where((mission) => mission.waiting.isNotEmpty);
    final missions = [...needs, ...root.missions.where((mission) => mission.waiting.isEmpty)];
    final label = count == 1 ? '1 mission' : '$count missions';
    return Container(
      margin: const EdgeInsets.symmetric(horizontal: 14, vertical: 4),
      decoration: BoxDecoration(
        border: Border.all(color: look.line),
        borderRadius: BorderRadius.circular(16),
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Semantics(
            expanded: _expandedMissions,
            child: Press(
              onTap: () => setState(() => _expandedMissions = !_expandedMissions),
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
                child: Row(
                  children: [
                    if (needs.isNotEmpty) ...[sign(needs.first), const SizedBox(width: 8)],
                    Expanded(
                      child: Text(label, style: const TextStyle(fontWeight: FontWeight.w600)),
                    ),
                    Icon(
                      _expandedMissions ? CupertinoIcons.chevron_up : CupertinoIcons.chevron_down,
                      size: 16,
                    ),
                  ],
                ),
              ),
            ),
          ),
          if (_expandedMissions)
            ConstrainedBox(
              constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(context).height * .22),
              child: ListView.builder(
                shrinkWrap: true,
                itemCount: count + 1,
                itemBuilder: (context, index) {
                  if (index == count) {
                    return ListenableBuilder(
                      listenable: _draft,
                      builder: (context, _) => _draft.empty
                          ? CupertinoButton(
                              onPressed: () {
                                setState(() => _expandedMissions = false);
                                _draft.write(
                                  tr(
                                    'Delegate this mission to a subagent in this project: ',
                                    'Confie cette mission à un sous-agent de ce projet : ',
                                  ),
                                );
                              },
                              child: Text(tr('＋ New mission', '＋ Nouvelle mission')),
                            )
                          : const SizedBox.shrink(),
                    );
                  }
                  final mission = missions[index];
                  final pending = mission.waiting.firstOrNull;
                  final status = pending != null
                      ? (pending.permission
                            ? tr('Review request', 'Voir la demande')
                            : tr('Open question', 'Ouvrir la question'))
                      : mission.familyRunning
                      ? tr('Running', 'En cours')
                      : mission.failed
                      ? tr('Failed', 'Échec')
                      : mission.unread
                      ? tr('Unread', 'Non lue')
                      : tr('Finished', 'Terminée');
                  return Press(
                    onTap: () => Navigator.of(context).push(
                      CupertinoPageRoute<void>(
                        builder: (_) => ChatPage(desk: _desk, id: mission.id),
                      ),
                    ),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 13),
                      child: Row(
                        children: [
                          sign(mission),
                          const SizedBox(width: 10),
                          Expanded(child: Text(named(mission), maxLines: 1, overflow: TextOverflow.ellipsis)),
                          const SizedBox(width: 8),
                          Flexible(
                            child: Text(status, style: TextStyle(fontSize: 14, color: look.soft)),
                          ),
                        ],
                      ),
                    ),
                  );
                },
              ),
            ),
        ],
      ),
    );
  }

  /// What the agent said about the command it wants to run.
  String? _why(Json request) {
    final call = (request['source'] as Json?)?['id'];
    for (final message in (_messages ?? const <Json>[]).reversed) {
      for (final part in message['content'] as List? ?? const <dynamic>[]) {
        if (part is Json && part['type'] == 'tool' && part['id'] == call) {
          return ((part['state'] as Json?)?['input'] as Json?)?['description'] as String?;
        }
      }
    }
    return null;
  }

  Widget _talk(Conversation? own, Json? asked) {
    final look = Look.of(context);
    final messages = _messages == null ? null : _shown;
    if (_gone) {
      return Center(
        child: Text(
          widget.passing
              ? tr('This chat was erased.', 'Ce chat a été effacé.')
              : tr('This conversation was deleted.', 'Cette conversation a été supprimée.'),
          style: TextStyle(color: look.soft),
        ),
      );
    }
    if (messages == null) return const Center(child: CupertinoActivityIndicator());
    final parts = <Widget>[];
    var tools = <Json>[];
    Json? busy;
    void fold() {
      if (tools.isEmpty) return;
      final id = tools.first['id'] as String;
      final of = tools;
      parts.add(
        _Steps(
          of,
          _open.contains(id),
          () => setState(() => _open.remove(id) || _open.add(id)),
          key: ValueKey(id),
        ),
      );
      tools = [];
    }

    for (final message in messages) {
      final id = message['id'] as String;
      switch (message['type']) {
        // What agents of one folder tell each other stays between them.
        case 'user' when _note(message):
          break;
        case 'user':
          fold();
          parts.add(_mine(look, message['text'] as String? ?? '', (message['files'] as List?)?.length ?? 0));
        case 'shell':
          fold();
          parts.add(_Code('\$ ${message['command']}'));
        case 'assistant':
          final content = message['content'] as List? ?? const <dynamic>[];
          for (final (at, part) in content.cast<Json>().indexed) {
            if (part['type'] == 'tool') {
              // The one under way has its own line, or is what the agent asks for.
              final status = (part['state'] as Json?)?['status'];
              if (status == 'completed' || status == 'error') {
                tools.add(part);
              } else {
                busy = part;
              }
            }
            if (part['type'] == 'text' && (part['text'] as String).trim().isNotEmpty) {
              fold();
              parts.add(Said(part['text'] as String, key: ValueKey('$id $at')));
            }
          }
          final error = message['error'];
          if (error is Json && error['type'] != 'aborted') {
            fold();
            parts.add(Text('${error['message']}', style: const TextStyle(fontSize: 15, color: Look.red)));
          }
      }
    }
    fold();
    if (own?.running != true && messages.lastOrNull?['type'] != 'user') {
      final last = messages.lastWhere((own) => own['type'] == 'assistant', orElse: () => const {});
      final text = said(last);
      if (text.isNotEmpty) parts.add(_Actions('${last['id']}', text));
      if (_changes.isNotEmpty && own != null) {
        parts.add(Changed(_changes, onOpen: _review, onUndo: _asking == null ? null : _undo));
      }
    }
    if (own?.revert != null) {
      parts.add(
        Row(
          children: [
            Expanded(
              child: Text(
                tr('Changes undone', 'Modifications annulées'),
                style: TextStyle(fontSize: 15, color: look.soft),
              ),
            ),
            _act(tr('Bring back', 'Rétablir'), _redo),
          ],
        ),
      );
    }
    for (final own in _pending.where((own) => !_note(own['payload'] as Json))) {
      final payload = own['payload'] as Json;
      parts.add(
        _mine(look, payload['text'] as String? ?? '', (payload['files'] as List?)?.length ?? 0, waiting: own),
      );
    }
    for (final sent in _sent) {
      parts.add(_mine(look, sent.text, sent.images.length, sent: sent));
    }
    if (asked != null && asked['permission'] != true) {
      final about = explanation(asked);
      if (about != null) parts.add(Said(about));
    }
    if (own?.running == true && asked == null) {
      parts.add(
        Row(
          children: [
            const Working(),
            const SizedBox(width: 11),
            Expanded(
              child: Text(
                busy == null ? tr('Working', 'Travaille') : _Steps.name(busy),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(fontSize: 15),
              ),
            ),
          ],
        ),
      );
    }
    // Built from the bottom, where the user is, and which stays in place when more comes.
    // A short one starts at the top.
    return Align(
      alignment: Alignment.topCenter,
      child: ListView.separated(
        reverse: true,
        shrinkWrap: true,
        keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
        padding: const EdgeInsets.fromLTRB(20, 16, 20, 20),
        itemCount: parts.length,
        separatorBuilder: (_, _) => const SizedBox(height: 16),
        itemBuilder: (_, at) => parts[parts.length - 1 - at],
      ),
    );
  }

  /// Where a message comes from that the user did not write here.
  static Map<dynamic, dynamic>? _origin(Json message) => switch (message['metadata']) {
    {'sessionOrigin': final Map<dynamic, dynamic> origin} => origin,
    _ => null,
  };

  static bool _note(Json message) => _origin(message)?['note'] == true;

  /// Whether the agent of another conversation wrote a message that waits.
  static bool _foreign(Json waiting) => _origin(waiting['payload'] as Json) != null;

  Widget _mine(Look look, String text, int pictures, {_Sent? sent, Json? waiting}) => Column(
    crossAxisAlignment: CrossAxisAlignment.end,
    children: [
      Opacity(
        opacity: sent == null && waiting == null ? 1 : .6,
        child: Container(
          margin: const EdgeInsets.only(left: 48),
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
          decoration: BoxDecoration(color: look.fill, borderRadius: BorderRadius.circular(20)),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              if (text.isNotEmpty) Typed(text),
              if (pictures > 0)
                Text(
                  tr(
                    pictures == 1 ? '1 picture' : '$pictures pictures',
                    pictures == 1 ? '1 image' : '$pictures images',
                  ),
                  style: TextStyle(fontSize: 15, color: look.soft),
                ),
            ],
          ),
        ),
      ),
      if (waiting != null)
        Row(
          mainAxisAlignment: MainAxisAlignment.end,
          children: [
            Flexible(
              child: Text(
                _foreign(waiting)
                    ? tr('From another conversation', 'D’une autre conversation')
                    : tr('Waiting', 'En attente'),
                style: TextStyle(fontSize: 14, color: look.soft),
              ),
            ),
            if (waiting['delivery'] == 'queue')
              _act(
                tr('Steer', 'Réorienter'),
                () => _do(() async {
                  await _desk.steer(widget.id, waiting['id'] as String);
                  if (mounted) await _load();
                }),
              ),
            if (pictures == 0 && !_foreign(waiting))
              _icon(tr('Edit', 'Modifier'), CupertinoIcons.pencil, () => _withdraw(waiting, true)),
            _icon(tr('Delete', 'Supprimer'), CupertinoIcons.trash, () => _withdraw(waiting, false)),
          ],
        ),
      if (sent != null && sent.failed)
        Press(
          onTap: () => _send(sent),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(20, 8, 4, 8),
            child: Text(
              tr('Not sent. Try again', 'Non envoyé. Réessayer'),
              style: const TextStyle(fontSize: 15, color: Look.red),
            ),
          ),
        ),
    ],
  );

  Widget _icon(String label, IconData icon, VoidCallback onTap) => Press(
    label: label,
    onTap: onTap,
    child: SizedBox(width: 44, height: 44, child: Icon(icon, size: 18, color: Look.of(context).ink)),
  );

  Widget _act(String text, VoidCallback onTap) => Press(
    onTap: onTap,
    child: Padding(
      padding: const EdgeInsets.fromLTRB(14, 9, 2, 9),
      child: Text(text, style: const TextStyle(fontSize: 14, fontWeight: FontWeight.w500)),
    ),
  );

  Widget _composer(Conversation? own) {
    final running = own?.running == true;
    final model = _model;
    return SafeArea(
      top: false,
      minimum: const EdgeInsets.only(bottom: 12),
      child: Composer(
        draft: _draft,
        hint: running ? tr('Add an instruction', 'Ajouter une consigne') : tr('Reply', 'Répondre'),
        model: model == null ? tr('Model', 'Modèle') : title(model, _desk.known),
        level: effort(model?.variant ?? ''),
        onModel: own == null ? null : _pick,
        onSend: _send,
        onStop: running ? _stop : null,
      ),
    );
  }
}

/// What can be done with the last reply.
class _Actions extends StatelessWidget {
  const _Actions(this.id, this.text);
  final String id, text;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    Widget one(IconData icon, String label, VoidCallback onTap) => Press(
      onTap: onTap,
      label: label,
      child: SizedBox(width: 42, height: 40, child: Icon(icon, size: 19, color: look.soft)),
    );
    return Transform.translate(
      offset: const Offset(-11, -6),
      child: Row(
        children: [
          one(CupertinoIcons.doc_on_doc, tr('Copy', 'Copier'), () {
            Clipboard.setData(ClipboardData(text: text));
            HapticFeedback.lightImpact();
            tell(context, tr('Copied.', 'Copié.'));
          }),
          ValueListenableBuilder(
            valueListenable: Voice.reading,
            builder: (_, own, _) => one(
              own == id ? CupertinoIcons.stop_circle : CupertinoIcons.speaker_2,
              own == id ? tr('Stop reading', 'Arrêter la lecture') : tr('Listen', 'Écouter'),
              () => unawaited(Voice.toggle(id, text)),
            ),
          ),
          one(CupertinoIcons.share, tr('Share', 'Partager'), () => unawaited(Voice.share(text))),
        ],
      ),
    );
  }
}

class _Code extends StatelessWidget {
  const _Code(this.text);
  final String text;
  @override
  Widget build(BuildContext context) => Container(
    width: double.infinity,
    padding: const EdgeInsets.all(14),
    decoration: BoxDecoration(color: Look.of(context).fill, borderRadius: BorderRadius.circular(14)),
    child: SelectableText(text, style: const TextStyle(fontFamily: 'Menlo', fontSize: 14, height: 1.45)),
  );
}

/// What the agent did between two texts, in one line that opens.
class _Steps extends StatelessWidget {
  const _Steps(this.tools, this.open, this.onTap, {super.key});
  final List<Json> tools;
  final bool open;
  final VoidCallback onTap;

  static const _reads = {'read', 'glob', 'grep', 'list', 'webfetch', 'websearch'};
  static const _writes = {'edit', 'write', 'patch', 'apply_patch', 'multiedit'};

  static String name(Json tool) {
    final input = (tool['state'] as Json?)?['input'];
    final said = input is Json
        ? input['description'] ?? input['command'] ?? input['path'] ?? input['filePath'] ?? input['pattern']
        : null;
    final path = said is String && said.startsWith('/') ? said.split('/').last : said;
    final own = tool['name'] as String;
    return path is String && path.isNotEmpty ? path : own;
  }

  String get _summary {
    int count(Set<String> names) => tools.where((own) => names.contains(own['name'])).length;
    final reads = count(_reads), writes = count(_writes), runs = count({'shell'});
    final others = tools.length - reads - writes - runs;
    String many(int count, String en, String fr) =>
        tr('$count $en${count > 1 ? 's' : ''}', '$count $fr${count > 1 ? 's' : ''}');
    final all = [
      if (reads > 0) tr('looked at ${many(reads, 'item', '')}', 'a consulté ${many(reads, '', 'élément')}'),
      if (writes > 0) tr('made ${many(writes, 'change', '')}', 'a fait ${many(writes, '', 'modification')}'),
      if (runs > 0) tr('ran ${many(runs, 'command', '')}', 'a lancé ${many(runs, '', 'commande')}'),
      if (others > 0) tr('used ${many(others, 'tool', '')}', 'a utilisé ${many(others, '', 'outil')}'),
    ].join(', ');
    return all[0].toUpperCase() + all.substring(1);
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final soft = TextStyle(fontSize: 15, height: 1.4, letterSpacing: -.2, color: look.soft);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Press(
          onTap: onTap,
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 6),
            child: Row(
              children: [
                Flexible(child: Text(_summary, style: soft)),
                const SizedBox(width: 6),
                Icon(
                  open ? CupertinoIcons.chevron_down : CupertinoIcons.chevron_forward,
                  size: 13,
                  color: look.soft,
                ),
              ],
            ),
          ),
        ),
        if (open)
          for (final tool in tools)
            Padding(
              padding: const EdgeInsets.only(left: 12, top: 6),
              child: Text(
                (tool['state'] as Json?)?['status'] == 'error'
                    ? tr('${name(tool)} (failed)', '${name(tool)} (échec)')
                    : name(tool),
                maxLines: 3,
                overflow: TextOverflow.ellipsis,
                style: soft,
              ),
            ),
      ],
    );
  }
}
