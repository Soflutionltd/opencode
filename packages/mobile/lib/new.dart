import 'dart:io';

import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter/services.dart';
import 'package:image_picker/image_picker.dart';
import 'package:material_ui/material_ui.dart';

import 'chat.dart';
import 'desk.dart';
import 'look.dart';
import 'mac.dart';
import 'mic.dart';
import 'words.dart';

/// The name of the maker of a model.
String maker(String id) => switch (id) {
  'anthropic' || 'claude-code' => 'Anthropic',
  'openai' => 'OpenAI',
  'google' => 'Google',
  'xai' => 'xAI',
  'openrouter' => 'OpenRouter',
  'deepseek' => 'DeepSeek',
  'mistral' => 'Mistral',
  'ollama' => 'Ollama',
  'lmstudio' => 'LM Studio',
  'vllm' => 'vLLM',
  'github-copilot' => 'GitHub Copilot',
  _ => id.isEmpty ? '' : id[0].toUpperCase() + id.substring(1),
};

class NewPage extends StatefulWidget {
  const NewPage({super.key, required this.desk});
  final Desk desk;
  @override
  State<NewPage> createState() => _NewPageState();
}

class _NewPageState extends State<NewPage> {
  final _text = TextEditingController();
  late final _mic = Mic(_text);
  final _images = <File>[];
  Project? _project;
  Json? _model;
  bool _busy = false;

  /// Kept when sending fails after the conversation was made.
  String? _made;
  final _message = Desk.name('msg');

  Desk get _desk => widget.desk;

  @override
  void initState() {
    super.initState();
    final last = _desk.conversations.map((own) => _desk.project(own.project)).nonNulls.firstOrNull;
    _project = last ?? _desk.projects.firstOrNull;
    _usual();
  }

  @override
  void dispose() {
    _mic.dispose();
    _text.dispose();
    super.dispose();
  }

  String get _place => 'location%5Bdirectory%5D=${Uri.encodeQueryComponent(_project?.directory ?? '')}';

  /// The model the Mac would take.
  Future<void> _usual() async {
    final project = _project;
    if (project == null) return;
    try {
      final said = await _desk.mac.ask('GET', '/api/model/default?$_place') as Json;
      if (mounted && project == _project) setState(() => _model = said['data'] as Json?);
    } on Exception {
      // The Mac takes its own when none is said.
    }
  }

  Future<T?> _choose<T>(String title, List<(String?, String, T)> all, bool Function(T) chosen) =>
      sheet<T>(context, (context) {
        final look = Look.of(context);
        return ConstrainedBox(
          constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(context).height * .7),
          child: ListView(
            shrinkWrap: true,
            padding: const EdgeInsets.fromLTRB(20, 24, 20, 8),
            children: [
              Text(title, style: const TextStyle(fontSize: 22, fontWeight: FontWeight.w700)),
              const SizedBox(height: 6),
              for (final (at, (group, name, value)) in all.indexed) ...[
                if (group != null && (at == 0 || all[at - 1].$1 != group))
                  Padding(
                    padding: const EdgeInsets.only(top: 16, bottom: 2),
                    child: Text(
                      group,
                      style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600, color: look.soft),
                    ),
                  ),
                Press(
                  onTap: () => Navigator.of(context).pop(value),
                  child: Container(
                    constraints: const BoxConstraints(minHeight: 48),
                    decoration: BoxDecoration(
                      border: Border(bottom: BorderSide(color: look.line, width: .5)),
                    ),
                    child: Row(
                      children: [
                        Expanded(child: Text(name, maxLines: 1, overflow: TextOverflow.ellipsis)),
                        if (chosen(value)) const Icon(CupertinoIcons.checkmark, size: 18),
                      ],
                    ),
                  ),
                ),
              ],
            ],
          ),
        );
      });

  Future<void> _pickProject() async {
    final own = await _choose(tr('Project', 'Projet'), [
      for (final own in _desk.projects) (null, own.name, own),
    ], (own) => own.id == _project?.id);
    if (own == null) return;
    setState(() => _project = own);
    await _usual();
  }

  Future<void> _pickModel() async {
    final List<Json> all;
    try {
      final said = await _desk.mac.ask('GET', '/api/model?$_place') as Json;
      all = (said['data'] as List).cast<Json>().where((own) => own['enabled'] != false).toList();
    } on Exception {
      if (mounted) tell(context, tr('Your Mac did not answer.', 'Votre Mac n’a pas répondu.'));
      return;
    }
    if (!mounted) return;
    all.sort((a, b) => maker(a['providerID'] as String).compareTo(maker(b['providerID'] as String)));
    final own = await _choose(tr('Model', 'Modèle'), [
      for (final own in all) (maker(own['providerID'] as String), own['name'] as String, own),
    ], (own) => own['id'] == _model?['id'] && own['providerID'] == _model?['providerID']);
    if (own != null) setState(() => _model = own);
  }

  Future<void> _send() async {
    final project = _project;
    if (project == null || _busy) return;
    await _mic.stop();
    setState(() => _busy = true);
    HapticFeedback.lightImpact();
    try {
      final model = _model;
      final ref = model == null ? null : {'id': model['id'], 'providerID': model['providerID']};
      final id = _made ??= await _desk.start(project.directory, ref);
      await _desk.send(id, _message, _text.text.trim(), _images);
      await _desk.refresh();
      if (mounted) Navigator.of(context).pop(id);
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

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final model = _model;
    return Scaffold(
      body: SafeArea(
        minimum: const EdgeInsets.only(bottom: 14),
        child: Column(
          children: [
            Head(tr('New conversation', 'Nouvelle conversation'), closes: true),
            _choice(look, tr('Project', 'Projet'), _project?.name ?? '', _made == null ? _pickProject : null),
            _choice(
              look,
              tr('Model', 'Modèle'),
              model == null
                  ? tr('The one of the Mac', 'Celui du Mac')
                  : '${maker(model['providerID'] as String)} / ${model['name']}',
              _made == null ? _pickModel : null,
            ),
            Expanded(
              child: CupertinoTextField.borderless(
                controller: _text,
                autofocus: true,
                expands: true,
                maxLines: null,
                textAlignVertical: TextAlignVertical.top,
                textCapitalization: TextCapitalization.sentences,
                padding: const EdgeInsets.all(20),
                placeholder: tr('What should it do?', 'Que doit-il faire ?'),
                placeholderStyle: TextStyle(color: look.soft),
                style: TextStyle(fontSize: 21, height: 1.4, letterSpacing: -.3, color: look.ink),
              ),
            ),
            if (_images.isNotEmpty) Pictures(_images, (own) => setState(() => _images.remove(own))),
            Padding(
              padding: const EdgeInsets.fromLTRB(20, 8, 20, 0),
              child: ListenableBuilder(
                listenable: Listenable.merge([_text, _mic]),
                builder: (context, _) => Row(
                  children: [
                    Round(CupertinoIcons.plus, tr('Add pictures', 'Ajouter des images'), () async {
                      final found = await ImagePicker().pickMultiImage(
                        maxWidth: 2000,
                        maxHeight: 2000,
                        imageQuality: 85,
                        limit: 5,
                      );
                      if (mounted) setState(() => _images.addAll(found.map((own) => File(own.path))));
                    }, size: 52),
                    Expanded(
                      child: Text(
                        _mic.active ? tr('Listening', 'Dictée en cours') : '',
                        textAlign: TextAlign.center,
                        style: TextStyle(color: look.soft),
                      ),
                    ),
                    MicButton(_mic),
                    const SizedBox(width: 12),
                    Round(
                      CupertinoIcons.arrow_up,
                      tr('Send', 'Envoyer'),
                      _busy || _text.text.trim().isEmpty ? null : _send,
                      dark: true,
                      size: 52,
                    ),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _choice(Look look, String name, String value, VoidCallback? onTap) => Press(
    onTap: onTap,
    child: Container(
      margin: const EdgeInsets.symmetric(horizontal: 20),
      constraints: const BoxConstraints(minHeight: 50),
      decoration: BoxDecoration(
        border: Border(bottom: BorderSide(color: look.line, width: .5)),
      ),
      child: Row(
        children: [
          Text(name, style: TextStyle(color: look.soft)),
          const SizedBox(width: 16),
          Expanded(
            child: Text(value, maxLines: 1, overflow: TextOverflow.ellipsis, textAlign: TextAlign.end),
          ),
          const SizedBox(width: 7),
          Icon(CupertinoIcons.chevron_down, size: 14, color: look.soft),
        ],
      ),
    ),
  );
}
