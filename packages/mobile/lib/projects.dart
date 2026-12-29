import 'dart:async';

import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:material_ui/material_ui.dart';

import 'desk.dart';
import 'look.dart';
import 'mac.dart';
import 'new.dart';
import 'review.dart';
import 'rows.dart';
import 'said.dart';
import 'words.dart';

String _many(int count) => switch (count) {
  0 => tr('No conversation', 'Aucune conversation'),
  1 => tr('1 conversation', '1 conversation'),
  _ => tr('$count conversations', '$count conversations'),
};

class ProjectList extends StatelessWidget {
  const ProjectList({super.key, required this.desk, required this.padding, required this.onOpen});
  final Desk desk;
  final EdgeInsets padding;
  final ValueChanged<Project> onOpen;

  @override
  Widget build(BuildContext context) {
    final all = byUse(desk);
    // Text in another size needs another height.
    final tall = 88 + MediaQuery.textScalerOf(context).scale(56);
    return CustomScrollView(
      slivers: [
        SliverPadding(
          padding: EdgeInsets.only(top: padding.top),
          sliver: SliverList.list(
            children: [
              Name(tr('Projects', 'Projets')),
              if (desk.line == Line.lost) Away(desk),
              if (!desk.loaded && desk.line != Line.lost)
                const Padding(padding: EdgeInsets.only(top: 110), child: CupertinoActivityIndicator()),
              if (desk.loaded && all.isEmpty)
                Nothing(
                  tr(
                    'No project yet. Open a folder in ArcCode on your Mac.',
                    'Aucun projet. Ouvrez un dossier dans ArcCode sur votre Mac.',
                  ),
                ),
            ],
          ),
        ),
        SliverPadding(
          padding: EdgeInsets.fromLTRB(20, 10, 20, padding.bottom),
          sliver: SliverGrid.builder(
            gridDelegate: SliverGridDelegateWithMaxCrossAxisExtent(
              maxCrossAxisExtent: 240,
              mainAxisExtent: tall,
              crossAxisSpacing: 12,
              mainAxisSpacing: 12,
            ),
            itemCount: all.length,
            itemBuilder: (context, at) => _card(context, all[at]),
          ),
        ),
      ],
    );
  }

  Widget _card(BuildContext context, Project own) {
    final look = Look.of(context);
    final chats = desk.conversations.where((chat) => chat.project == own.id).toList();
    return Press(
      onTap: () => onOpen(own),
      child: Container(
        padding: const EdgeInsets.all(16),
        decoration: BoxDecoration(
          border: Border.all(color: look.line),
          borderRadius: BorderRadius.circular(24),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                const Icon(CupertinoIcons.folder, size: 22),
                const Spacer(),
                if (chats.any((own) => own.waiting.isNotEmpty)) const Sign(waiting: true),
                const SizedBox(width: 6),
                if (chats.any((own) => own.running && own.waiting.isEmpty)) const Working(),
                const SizedBox(width: 6),
                if (chats.any((own) => own.unread)) const Sign(unread: true),
              ],
            ),
            const Spacer(),
            Text(
              own.name,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(fontWeight: FontWeight.w600, height: 1.3),
            ),
            Text(
              _many(chats.length),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(fontSize: 14, height: 1.35, color: look.soft),
            ),
          ],
        ),
      ),
    );
  }
}

/// A project: its conversations, its files and what the agents are told in it.
class ProjectPage extends StatefulWidget {
  const ProjectPage({
    super.key,
    required this.desk,
    required this.project,
    required this.onOpen,
    required this.onNew,
  });
  final Desk desk;
  final Project project;
  final ValueChanged<String> onOpen;
  final VoidCallback onNew;
  @override
  State<ProjectPage> createState() => _ProjectPageState();
}

class _ProjectPageState extends State<ProjectPage> {
  static const _guides = ['AGENTS.md', 'CLAUDE.md'];
  late final _start = Beginning(widget.desk, project: widget.project);
  late final Future<String?> _guide = _find();
  String? _branch;
  int _tab = 0;

  Desk get _desk => widget.desk;

  @override
  void initState() {
    super.initState();
    unawaited(_desk.learn(widget.project.directory));
    unawaited(_look());
  }

  @override
  void dispose() {
    _start.dispose();
    super.dispose();
  }

  Future<void> _look() async {
    try {
      final found = await _desk.branch(widget.project.id);
      if (mounted) setState(() => _branch = found['branch'] as String?);
    } on Exception {
      // Its name is enough.
    }
  }

  /// What the agents are told in this project.
  Future<String?> _find() async {
    for (final name in _guides) {
      try {
        return (await _desk.files(widget.project.id, name))['text'] as String?;
      } on Refused catch (error) {
        if (error.status != 404) rethrow;
      }
    }
    return null;
  }

  Widget _said() => FutureBuilder(
    future: _guide,
    builder: (context, found) {
      if (found.connectionState != ConnectionState.done) {
        return const Center(child: CupertinoActivityIndicator());
      }
      if (found.hasError) return _wrong(found.error!);
      final text = found.data;
      if (text == null || text.trim().isEmpty) {
        return Nothing(
          tr(
            'No instructions yet. Ask the agent to write some: it follows them in every conversation of this project.',
            'Aucune consigne. Demandez à l’agent d’en écrire : il les suivra dans toutes les conversations de ce projet.',
          ),
        );
      }
      return SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(20, 12, 20, 24),
        child: SizedBox(width: double.infinity, child: Said(text)),
      );
    },
  );

  Widget _chats() => ListenableBuilder(
    listenable: _desk,
    builder: (context, _) {
      final all = _desk.conversations.where((own) => own.project == widget.project.id).toList();
      return ListView(
        padding: const EdgeInsets.only(bottom: 20),
        children: [
          if (_desk.line == Line.lost) Away(_desk),
          if (all.isEmpty) Nothing(tr('No conversation yet.', 'Aucune conversation pour l’instant.')),
          for (final own in all) ChatRow(_desk, own, widget.onOpen, key: ValueKey(own.id)),
        ],
      );
    },
  );

  @override
  Widget build(BuildContext context) {
    final names = [
      tr('Conversations', 'Conversations'),
      tr('Files', 'Fichiers'),
      tr('Instructions', 'Consignes'),
    ];
    final branch = _branch;
    return Scaffold(
      body: SafeArea(
        minimum: const EdgeInsets.only(bottom: 12),
        child: Column(
          children: [
            Head(
              widget.project.name,
              under: branch == null
                  ? _desk.mac.name
                  : tr('${_desk.mac.name}, branch $branch', '${_desk.mac.name}, branche $branch'),
              after: Round(CupertinoIcons.square_pencil, tr('New task', 'Nouvelle tâche'), widget.onNew),
            ),
            Pills(names, _tab, (own) => setState(() => _tab = own)),
            Expanded(
              child: switch (_tab) {
                0 => _chats(),
                1 => Folder(_desk, widget.project.id, ''),
                _ => _said(),
              },
            ),
            Starter(
              _start,
              tr('New request in ${widget.project.name}', 'Nouvelle demande dans ${widget.project.name}'),
              widget.onOpen,
            ),
          ],
        ),
      ),
    );
  }
}

Widget _wrong(Object error) =>
    Nothing(error is Refused ? error.message : tr('Your Mac did not answer.', 'Votre Mac n’a pas répondu.'));

/// What a folder of a project holds.
class Folder extends StatefulWidget {
  const Folder(this.desk, this.project, this.path, {super.key});
  final Desk desk;
  final String project, path;
  @override
  State<Folder> createState() => _FolderState();
}

class _FolderState extends State<Folder> {
  late final _held = widget.desk.files(widget.project, widget.path);

  @override
  Widget build(BuildContext context) => FutureBuilder(
    future: _held,
    builder: (context, found) {
      if (found.hasError) return _wrong(found.error!);
      final all = (found.data?['entries'] as List?)?.cast<Json>();
      if (all == null) return const Center(child: CupertinoActivityIndicator());
      if (all.isEmpty) return Nothing(tr('Nothing in this folder.', 'Ce dossier est vide.'));
      final look = Look.of(context);
      return ListView.builder(
        padding: const EdgeInsets.fromLTRB(20, 4, 20, 20),
        itemCount: all.length,
        itemBuilder: (context, at) {
          final name = all[at]['name'] as String;
          final folder = all[at]['folder'] == true;
          return Press(
            onTap: () => Navigator.of(context).push(
              CupertinoPageRoute<void>(
                builder: (_) => FilePage(
                  desk: widget.desk,
                  project: widget.project,
                  path: widget.path.isEmpty ? name : '${widget.path}/$name',
                  folder: folder,
                ),
              ),
            ),
            child: Container(
              constraints: const BoxConstraints(minHeight: 50),
              decoration: BoxDecoration(
                border: Border(bottom: BorderSide(color: look.line, width: .5)),
              ),
              child: Row(
                children: [
                  Icon(folder ? CupertinoIcons.folder : CupertinoIcons.doc, size: 20),
                  const SizedBox(width: 12),
                  Expanded(child: Text(name, maxLines: 1, overflow: TextOverflow.ellipsis)),
                  Icon(CupertinoIcons.chevron_forward, size: 14, color: look.soft),
                ],
              ),
            ),
          );
        },
      );
    },
  );
}

/// A folder or a file of a project, to read.
class FilePage extends StatefulWidget {
  const FilePage({
    super.key,
    required this.desk,
    required this.project,
    required this.path,
    required this.folder,
  });
  final Desk desk;
  final String project, path;
  final bool folder;
  @override
  State<FilePage> createState() => _FilePageState();
}

class _FilePageState extends State<FilePage> {
  late final _held = widget.folder ? null : widget.desk.files(widget.project, widget.path);

  @override
  Widget build(BuildContext context) {
    final cut = widget.path.lastIndexOf('/');
    return Scaffold(
      body: SafeArea(
        bottom: false,
        child: Column(
          children: [
            Head(widget.path.substring(cut + 1), under: cut < 0 ? null : widget.path.substring(0, cut)),
            Expanded(
              child: widget.folder
                  ? Folder(widget.desk, widget.project, widget.path)
                  : FutureBuilder(future: _held, builder: (context, found) => _text(context, found)),
            ),
          ],
        ),
      ),
    );
  }

  Widget _text(BuildContext context, AsyncSnapshot<Json> found) {
    if (found.hasError) return _wrong(found.error!);
    final own = found.data;
    if (own == null) return const Center(child: CupertinoActivityIndicator());
    final text = own['text'] as String?;
    if (text == null) {
      return Nothing(tr('This file is not text.', 'Ce fichier n’est pas du texte.'));
    }
    final look = Look.of(context);
    final note = Padding(
      padding: const EdgeInsets.only(top: 14),
      child: Text(
        tr('Only the start of this long file is shown.', 'Seul le début de ce long fichier est affiché.'),
        style: TextStyle(fontSize: 15, color: look.soft),
      ),
    );
    final room = EdgeInsets.fromLTRB(20, 8, 20, MediaQuery.paddingOf(context).bottom + 24);
    if (widget.path.toLowerCase().endsWith('.md')) {
      return SingleChildScrollView(
        padding: room,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [Said(text), if (own['cut'] == true) note],
        ),
      );
    }
    // Line by line: a long file is not laid out whole.
    final lines = text.split('\n');
    return SelectionArea(
      child: ListView.builder(
        padding: room.copyWith(left: 0),
        itemCount: lines.length + 1,
        itemBuilder: (context, at) => at < lines.length
            ? CodeLine(at + 1, lines[at])
            : own['cut'] == true
            ? note
            : const SizedBox(),
      ),
    );
  }
}

class SearchPage extends StatefulWidget {
  const SearchPage({super.key, required this.desk, required this.onOpen});
  final Desk desk;
  final ValueChanged<String> onOpen;
  @override
  State<SearchPage> createState() => _SearchPageState();
}

class _SearchPageState extends State<SearchPage> {
  final _text = TextEditingController();

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final desk = widget.desk;
    return Scaffold(
      body: SafeArea(
        bottom: false,
        child: Column(
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 8, 16, 8),
              child: Row(
                children: [
                  Round(CupertinoIcons.chevron_back, tr('Back', 'Retour'), () => Navigator.of(context).pop()),
                  const SizedBox(width: 10),
                  Expanded(
                    child: CupertinoTextField(
                      controller: _text,
                      autofocus: true,
                      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 11),
                      clearButtonMode: OverlayVisibilityMode.editing,
                      placeholder: tr('Search a conversation', 'Rechercher une conversation'),
                      placeholderStyle: TextStyle(color: look.soft),
                      style: TextStyle(fontSize: 17, color: look.ink),
                      decoration: BoxDecoration(color: look.fill, borderRadius: BorderRadius.circular(22)),
                    ),
                  ),
                ],
              ),
            ),
            Expanded(
              child: ListenableBuilder(
                listenable: Listenable.merge([desk, _text]),
                builder: (context, _) {
                  final words = _text.text.trim().toLowerCase();
                  final found = desk.conversations.where((own) {
                    final project = desk.project(own.project)?.name ?? '';
                    return '${own.title}\n$project\n${own.preview}'.toLowerCase().contains(words);
                  }).toList();
                  if (found.isEmpty) {
                    return Align(
                      alignment: Alignment.topCenter,
                      child: Nothing(tr('Nothing found.', 'Rien trouvé.')),
                    );
                  }
                  return ListView.builder(
                    keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
                    padding: EdgeInsets.only(bottom: MediaQuery.paddingOf(context).bottom + 20),
                    itemCount: found.length,
                    itemBuilder: (context, at) => ChatRow(
                      desk,
                      found[at],
                      widget.onOpen,
                      project: desk.project(found[at].project)?.name,
                      key: ValueKey(found[at].id),
                    ),
                  );
                },
              ),
            ),
          ],
        ),
      ),
    );
  }
}
