import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'composer.dart';
import 'desk.dart';
import 'look.dart';
import 'mac.dart';
import 'models.dart';
import 'words.dart';

/// A conversation about to start, in a project or without one.
class Beginning extends ChangeNotifier {
  Beginning(this.desk, {this.project, this.chat = false}) {
    if (!chat) {
      final last = desk.conversations.map((own) => desk.project(own.project)).nonNulls.firstOrNull;
      project ??= last ?? desk.projects.firstOrNull;
    }
    desk.addListener(notifyListeners);
  }
  final Desk desk;
  final bool chat;
  final draft = Draft();
  Project? project;
  Choice? _choice;
  bool busy = false;

  /// Works in a copy of the project.
  bool apart = false;

  /// Asks before every action, instead of what the Mac does by itself.
  bool asks = false;

  /// Kept, so that trying again after a cut makes one conversation and sends one message.
  String _sid = Desk.name('ses'), _message = Desk.name('msg');
  String? _place;
  bool _made = false;

  bool get fixed => _made || busy || _place != null;

  /// The one the user took, or the one used last.
  Choice? get choice {
    final last = desk.conversations.where((own) => own.chat == chat).firstOrNull;
    return _choice ?? Choice.of((last ?? desk.conversations.firstOrNull)?.model);
  }

  set choice(Choice? own) {
    _choice = own;
    notifyListeners();
  }

  void work(Project own) {
    if (own.id != project?.id) apart = false;
    project = own;
    notifyListeners();
  }

  void set({bool? apart, bool? asks}) {
    this.apart = apart ?? this.apart;
    this.asks = asks ?? this.asks;
    notifyListeners();
  }

  /// The conversation that started, or null after telling why it did not.
  Future<String?> send(BuildContext context) async {
    if (busy || draft.empty || (!chat && project == null)) return null;
    busy = true;
    notifyListeners();
    await draft.mic.stop();
    HapticFeedback.lightImpact();
    try {
      final place = chat
          ? _place ??= await desk.scratch()
          : apart
          ? _place ??= await desk.copy(project!.id)
          : project!.directory;
      final model = choice;
      if (!_made) await desk.start(_sid, place, model?.json);
      _made = true;
      if (asks) await desk.guard(_sid);
      await desk.send(_sid, _message, draft.words, draft.images);
      final sid = _sid;
      _sid = Desk.name('ses');
      _message = Desk.name('msg');
      _place = null;
      _made = false;
      draft.clear();
      await desk.refresh();
      return sid;
    } on Refused catch (error) {
      if (context.mounted) tell(context, error.message);
    } on Unreachable {
      if (context.mounted) {
        tell(context, tr('Your Mac did not answer. Try again.', 'Votre Mac n’a pas répondu. Réessayez.'));
      }
    } finally {
      busy = false;
      if (!_over) notifyListeners();
    }
    return null;
  }

  bool _over = false;

  @override
  void dispose() {
    _over = true;
    desk.removeListener(notifyListeners);
    draft.dispose();
    super.dispose();
  }
}

/// Where its first message is written.
class Starter extends StatelessWidget {
  const Starter(this.own, this.hint, this.onMade, {super.key, this.autofocus = false});
  final Beginning own;
  final String hint;
  final ValueChanged<String> onMade;
  final bool autofocus;

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: own,
    builder: (context, _) {
      final choice = own.choice;
      return Composer(
        draft: own.draft,
        hint: hint,
        autofocus: autofocus,
        busy: own.busy || !own.desk.loaded,
        model: choice == null ? tr('Model', 'Modèle') : title(choice, own.desk.known),
        level: effort(choice?.variant ?? ''),
        onModel: own.fixed
            ? null
            : () async {
                final taken = await pickModel(context, own.desk, own.project?.directory, own.choice);
                if (taken != null && context.mounted) own.choice = taken;
              },
        onSend: () async {
          final sid = await own.send(context);
          if (sid != null && context.mounted) onMade(sid);
        },
      );
    },
  );
}

/// A new task in a project.
class NewPage extends StatefulWidget {
  const NewPage({super.key, required this.desk, this.project});
  final Desk desk;
  final Project? project;
  @override
  State<NewPage> createState() => _NewPageState();
}

class _NewPageState extends State<NewPage> {
  late final _own = Beginning(widget.desk, project: widget.project);

  @override
  void initState() {
    super.initState();
    widget.desk.learn(_own.project?.directory);
    _look();
  }

  @override
  void dispose() {
    _own.dispose();
    super.dispose();
  }

  /// Whether the project can be copied, once known.
  bool _copies = false;

  Future<void> _look() async {
    final id = _own.project?.id;
    if (id == null) return;
    try {
      final found = await widget.desk.branch(id);
      if (mounted && _own.project?.id == id) setState(() => _copies = found['branch'] != null);
    } on Exception {
      // It can only work in the project itself.
    }
  }

  Future<void> _pick() async {
    final own = await pickProject(context, widget.desk, _own.project?.id);
    if (own == null || !mounted) return;
    setState(() => _copies = false);
    _own.work(own);
    await _look();
  }

  Future<void> _where() async {
    final apart = await _pickOne(
      tr('Work in', 'Travailler dans'),
      _own.apart,
      (
        tr('The project', 'Le projet'),
        tr('With the files as they are now.', 'Avec les fichiers dans leur état actuel.'),
      ),
      (
        tr('A copy', 'Une copie à part'),
        tr(
          'Your files do not move. It starts from what was last committed.',
          'Vos fichiers ne bougent pas. Elle part du dernier enregistrement.',
        ),
      ),
    );
    if (apart != null) _own.set(apart: apart);
  }

  Future<void> _access() async {
    final asks = await _pickOne(
      tr('Access', 'Accès'),
      _own.asks,
      (
        tr('Approve for me', 'Approuver à ma place'),
        tr(
          'You are asked only for what may do harm.',
          'On ne vous demande que ce qui peut faire des dégâts.',
        ),
      ),
      (tr('Always ask', 'Toujours demander'), tr('You approve each action.', 'Vous validez chaque action.')),
    );
    if (asks != null) _own.set(asks: asks);
  }

  /// One of two, the second one standing for yes.
  Future<bool?> _pickOne(String name, bool now, (String, String) no, (String, String) yes) => sheet<bool>(
    context,
    (context) => Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Head(name, closes: true),
        Flexible(
          child: SingleChildScrollView(
            padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
            child: Block(
              children: [
                for (final (own, (title, about)) in [(false, no), (true, yes)])
                  Semantics(
                    selected: own == now,
                    child: Press(
                      onTap: () => Navigator.of(context).pop(own),
                      child: Padding(
                        padding: const EdgeInsets.symmetric(vertical: 11),
                        child: Row(
                          children: [
                            Expanded(
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: [
                                  Text(title, style: const TextStyle(fontWeight: FontWeight.w600)),
                                  Text(
                                    about,
                                    style: TextStyle(
                                      fontSize: 15,
                                      height: 1.35,
                                      color: Look.of(context).soft,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                            if (own == now) const Icon(CupertinoIcons.checkmark, size: 18),
                          ],
                        ),
                      ),
                    ),
                  ),
              ],
            ),
          ),
        ),
      ],
    ),
  );

  Widget _row(Look look, IconData icon, String name, String now, VoidCallback onTap) => Press(
    onTap: _own.fixed ? null : onTap,
    child: ConstrainedBox(
      constraints: const BoxConstraints(minHeight: 50),
      child: Row(
        children: [
          Icon(icon, size: 20),
          const SizedBox(width: 11),
          Text(name, style: TextStyle(color: look.soft)),
          const SizedBox(width: 16),
          Expanded(
            child: Text(
              now,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              textAlign: TextAlign.end,
              style: const TextStyle(fontWeight: FontWeight.w500),
            ),
          ),
          const SizedBox(width: 7),
          Icon(CupertinoIcons.chevron_down, size: 14, color: look.soft),
        ],
      ),
    ),
  );

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    return Scaffold(
      body: SafeArea(
        minimum: const EdgeInsets.only(bottom: 12),
        child: ListenableBuilder(
          listenable: _own,
          builder: (context, _) {
            final name = _own.project?.name ?? '';
            return Column(
              children: [
                Head(tr('New task', 'Nouvelle tâche'), closes: true),
                Expanded(
                  child: Center(
                    child: SingleChildScrollView(
                      padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 12),
                      child: Column(
                        children: [
                          Text(
                            tr('What should be done\nin $name?', 'Que faut-il faire\ndans $name ?'),
                            textAlign: TextAlign.center,
                            style: const TextStyle(
                              fontSize: 28,
                              height: 1.25,
                              letterSpacing: -.5,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                          const SizedBox(height: 24),
                          Container(
                            padding: const EdgeInsets.symmetric(horizontal: 16),
                            decoration: BoxDecoration(
                              border: Border.all(color: look.line),
                              borderRadius: BorderRadius.circular(22),
                            ),
                            child: Column(
                              children: [
                                _row(look, CupertinoIcons.folder, tr('Project', 'Projet'), name, _pick),
                                if (_copies) ...[
                                  Container(height: .5, color: look.line),
                                  _row(
                                    look,
                                    CupertinoIcons.arrow_branch,
                                    tr('Work in', 'Travailler dans'),
                                    _own.apart
                                        ? tr('A copy', 'Une copie à part')
                                        : tr('The project', 'Le projet'),
                                    _where,
                                  ),
                                ],
                                Container(height: .5, color: look.line),
                                _row(
                                  look,
                                  CupertinoIcons.shield,
                                  tr('Access', 'Accès'),
                                  _own.asks
                                      ? tr('Always ask', 'Toujours demander')
                                      : tr('Approve for me', 'Approuver à ma place'),
                                  _access,
                                ),
                              ],
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                ),
                Starter(
                  _own,
                  tr('Describe the task', 'Décrivez la tâche'),
                  (sid) => Navigator.of(context).pop(sid),
                  autofocus: true,
                ),
              ],
            );
          },
        ),
      ),
    );
  }
}

/// The projects, those used last first.
List<Project> byUse(Desk desk) {
  final order = <String, int>{};
  for (final own in desk.conversations) {
    order.putIfAbsent(own.project, () => order.length);
  }
  int at(Project own) => order[own.id] ?? order.length;
  return [...desk.projects]..sort((a, b) {
    final used = at(a).compareTo(at(b));
    return used != 0 ? used : a.name.toLowerCase().compareTo(b.name.toLowerCase());
  });
}

/// One of the projects, or none.
Future<Project?> pickProject(BuildContext context, Desk desk, String? now) => sheet<Project>(
  context,
  (context) => ConstrainedBox(
    constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(context).height * .75),
    child: Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Head(tr('Project', 'Projet'), closes: true),
        Flexible(
          child: ListView(
            shrinkWrap: true,
            padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
            children: [
              Block(
                children: [
                  for (final own in byUse(desk))
                    Press(
                      onTap: () => Navigator.of(context).pop(own),
                      child: ConstrainedBox(
                        constraints: const BoxConstraints(minHeight: 50),
                        child: Row(
                          children: [
                            Expanded(child: Text(own.name, maxLines: 1, overflow: TextOverflow.ellipsis)),
                            if (own.id == now) const Icon(CupertinoIcons.checkmark, size: 18),
                          ],
                        ),
                      ),
                    ),
                ],
              ),
            ],
          ),
        ),
      ],
    ),
  ),
);
