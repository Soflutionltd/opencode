import 'dart:async';
import 'dart:io';

import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:image_picker/image_picker.dart';
import 'package:url_launcher/url_launcher.dart';

import 'approve.dart';
import 'desk.dart';
import 'form.dart';
import 'look.dart';
import 'mac.dart';
import 'mic.dart';
import 'words.dart';

class ChatPage extends StatefulWidget {
  const ChatPage({super.key, required this.desk, required this.id});
  final Desk desk;
  final String id;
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
  final _text = TextEditingController();
  final _open = <String>{};
  final _sent = <_Sent>[];
  final _images = <File>[];
  late final StreamSubscription<String> _touched;
  late final Mic _mic = Mic(_text);
  Timer? _soon;
  List<Json>? _messages;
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
    _desk.addListener(_changed);
    _load();
    _changed();
  }

  @override
  void dispose() {
    _touched.cancel();
    _desk.removeListener(_changed);
    _soon?.cancel();
    _mic.dispose();
    _text.dispose();
    super.dispose();
  }

  void _changed() {
    final own = _own;
    if (own != null && own.unread) {
      unawaited(_desk.seen(own).then((_) {}, onError: (_) {}));
    }
    final waits = own?.waiting.firstOrNull;
    final key = waits == null
        ? null
        : '${waits.session} ${waits.permission} ${own!.waiting.length} ${waits.text}';
    if (key != _askedFor) {
      _askedFor = key;
      if (waits == null) {
        _asked = null;
      } else {
        unawaited(_ask(waits, key));
      }
    }
    if (mounted) setState(() {});
  }

  Future<void> _ask(Waiting waits, String? key) async {
    try {
      final found = await _desk.asked(waits);
      if (!mounted || key != _askedFor) return;
      final asked = found.firstOrNull;
      setState(() => _asked = asked == null ? null : {...asked, 'permission': waits.permission});
    } on Exception {
      _askedFor = null;
    }
  }

  Future<void> _load() async {
    if (_loading) {
      _stale = true;
      return;
    }
    _loading = true;
    try {
      final messages = await _desk.messages(widget.id);
      if (!mounted) return;
      final known = messages.map((own) => own['id']).toSet();
      setState(() {
        _messages = messages;
        _sent.removeWhere((own) => known.contains(own.id));
      });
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

  Future<void> _send([_Sent? again]) async {
    await _mic.stop();
    final text = _text.text.trim();
    if (again == null && text.isEmpty && _images.isEmpty) return;
    final sent = again ?? _Sent(Desk.name('msg'), text, [..._images]);
    setState(() {
      sent.failed = false;
      if (again == null) {
        _sent.add(sent);
        _text.clear();
        _images.clear();
      }
    });
    HapticFeedback.lightImpact();
    try {
      await _desk.send(widget.id, sent.id, sent.text, sent.images);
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

  Future<void> _picture() async {
    final found = await ImagePicker().pickMultiImage(
      maxWidth: 2000,
      maxHeight: 2000,
      imageQuality: 85,
      limit: 5,
    );
    if (mounted) setState(() => _images.addAll(found.map((own) => File(own.path))));
  }

  @override
  Widget build(BuildContext context) {
    final own = _own;
    final asked = _asked;
    final project = _desk.project(own?.project ?? '')?.name;
    final title = own?.title ?? '';
    return Scaffold(
      body: SafeArea(
        bottom: false,
        child: Column(
          children: [
            Head(title.isEmpty ? tr('New conversation', 'Nouvelle conversation') : title, under: project),
            Expanded(child: _talk(own, asked)),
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
    final messages = _messages;
    if (_gone) {
      return Center(
        child: Text(
          tr('This conversation was deleted.', 'Cette conversation a été supprimée.'),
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
              parts.add(_Said(part['text'] as String, key: ValueKey('$id $at')));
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
    for (final sent in _sent) {
      parts.add(_mine(look, sent.text, sent.images.length, sent: sent));
    }
    if (asked != null && asked['permission'] != true) {
      final about = explanation(asked);
      if (about != null) parts.add(_Said(about));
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

  Widget _mine(Look look, String text, int pictures, {_Sent? sent}) => Column(
    crossAxisAlignment: CrossAxisAlignment.end,
    children: [
      Opacity(
        opacity: sent == null ? 1 : .6,
        child: Container(
          margin: const EdgeInsets.only(left: 48),
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
          decoration: BoxDecoration(color: look.fill, borderRadius: BorderRadius.circular(20)),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              if (text.isNotEmpty) SelectableText(text),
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

  Widget _composer(Conversation? own) {
    final look = Look.of(context);
    return SafeArea(
      top: false,
      minimum: const EdgeInsets.only(bottom: 12),
      child: Container(
        margin: const EdgeInsets.symmetric(horizontal: 12),
        padding: const EdgeInsets.fromLTRB(8, 4, 8, 8),
        decoration: BoxDecoration(
          color: look.paper,
          border: Border.all(color: look.line),
          borderRadius: BorderRadius.circular(28),
          boxShadow: const [BoxShadow(color: Color(0x12000000), blurRadius: 22, offset: Offset(0, 6))],
        ),
        child: ListenableBuilder(
          listenable: Listenable.merge([_text, _mic]),
          builder: (context, _) {
            final empty = _text.text.trim().isEmpty && _images.isEmpty;
            final stops = empty && own?.running == true;
            return Column(
              children: [
                if (_images.isNotEmpty) Pictures(_images, (own) => setState(() => _images.remove(own))),
                CupertinoTextField.borderless(
                  controller: _text,
                  minLines: 1,
                  maxLines: 7,
                  textCapitalization: TextCapitalization.sentences,
                  padding: const EdgeInsets.fromLTRB(10, 10, 10, 6),
                  placeholder: _mic.active
                      ? tr('Speak', 'Parlez')
                      : own?.running == true
                      ? tr('Add an instruction', 'Ajouter une consigne')
                      : tr('Message', 'Message'),
                  placeholderStyle: TextStyle(color: look.soft),
                  style: TextStyle(fontSize: 17, height: 1.35, color: look.ink),
                ),
                Row(
                  children: [
                    _tool(CupertinoIcons.plus, tr('Add pictures', 'Ajouter des images'), _picture),
                    const Spacer(),
                    MicButton(_mic),
                    const SizedBox(width: 6),
                    Round(
                      stops ? CupertinoIcons.stop_fill : CupertinoIcons.arrow_up,
                      stops ? tr('Stop the agent', 'Arrêter l’agent') : tr('Send', 'Envoyer'),
                      stops
                          ? _stop
                          : empty
                          ? null
                          : _send,
                      dark: true,
                    ),
                  ],
                ),
              ],
            );
          },
        ),
      ),
    );
  }

  Widget _tool(IconData icon, String label, VoidCallback onTap) => Press(
    onTap: onTap,
    label: label,
    child: SizedBox(width: 44, height: 44, child: Icon(icon, size: 23, color: Look.of(context).ink)),
  );
}

/// Pictures about to be sent.
class Pictures extends StatelessWidget {
  const Pictures(this.all, this.onRemove, {super.key});
  final List<File> all;
  final void Function(File) onRemove;

  @override
  Widget build(BuildContext context) => SizedBox(
    height: 76,
    child: ListView(
      scrollDirection: Axis.horizontal,
      padding: const EdgeInsets.fromLTRB(6, 8, 6, 4),
      children: [
        for (final own in all)
          Press(
            onTap: () => onRemove(own),
            label: tr('Remove this picture', 'Retirer cette image'),
            child: Padding(
              padding: const EdgeInsets.only(right: 8),
              child: Stack(
                alignment: Alignment.topRight,
                children: [
                  ClipRRect(
                    borderRadius: BorderRadius.circular(14),
                    child: Image.file(own, width: 64, height: 64, cacheWidth: 200, fit: BoxFit.cover),
                  ),
                  const Padding(
                    padding: EdgeInsets.all(3),
                    child: Icon(CupertinoIcons.xmark_circle_fill, size: 20, color: Color(0xE6FFFFFF)),
                  ),
                ],
              ),
            ),
          ),
      ],
    ),
  );
}

class _Said extends StatelessWidget {
  const _Said(this.text, {super.key});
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
