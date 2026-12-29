import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter/services.dart';

import 'desk.dart';
import 'look.dart';
import 'mac.dart';
import 'words.dart';

/// The name of the maker of a model.
String maker(String id) => switch (id) {
  'anthropic' || 'claude-agent' || 'claude-code' => 'Anthropic',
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

/// How long a model thinks.
String effort(String id) => switch (id) {
  'none' => tr('None', 'Aucune'),
  'minimal' => tr('Minimal', 'Minimale'),
  'low' => tr('Low', 'Faible'),
  'medium' => tr('Medium', 'Moyenne'),
  'high' => tr('High', 'Élevée'),
  'xhigh' => tr('Very high', 'Très élevée'),
  'max' => 'Max',
  _ => id.isEmpty ? '' : id[0].toUpperCase() + id.substring(1),
};

/// A model and how long it thinks, as a conversation has them.
@immutable
class Choice {
  const Choice(this.provider, this.id, [this.variant]);

  static Choice? of(Json? own) {
    if (own == null) return null;
    final variant = own['variant'] as String?;
    return Choice(
      own['providerID'] as String,
      own['id'] as String,
      variant == 'default' || variant == '' ? null : variant,
    );
  }

  final String provider, id;
  final String? variant;

  Json get json => {'providerID': provider, 'id': id, 'variant': ?variant};
  bool names(Json model) => model['id'] == id && model['providerID'] == provider;

  @override
  bool operator ==(Object other) =>
      other is Choice && other.provider == provider && other.id == id && other.variant == variant;
  @override
  int get hashCode => Object.hash(provider, id, variant);
}

/// The name of a model without its maker, which stands beside it.
String short(Json model) {
  final name = model['name'] as String? ?? model['id'] as String;
  return maker(model['providerID'] as String) == 'Anthropic' ? name.replaceFirst('Claude ', '') : name;
}

String title(Choice own, List<Json> known) {
  final model = known.where(own.names).firstOrNull;
  return model == null ? own.id : short(model);
}

List<String> efforts(Json? model) => [
  for (final own in model?['variants'] as List? ?? const <dynamic>[]) (own as Json)['id'] as String,
];

String? _about(Json model) {
  if (maker(model['providerID'] as String) != 'Anthropic') return null;
  return switch (model['id']) {
    'fable' => tr('For the hardest requests', 'Pour les demandes les plus difficiles'),
    'opus' => tr('Complex work and everyday tasks', 'Travail complexe et tâches de tous les jours'),
    'sonnet' => tr('Efficient for simple tasks', 'Efficace pour les tâches simples'),
    'haiku' => tr('The fastest', 'Le plus rapide'),
    _ => null,
  };
}

/// Lets the user take another model, and how long it thinks. Null when nothing changed.
Future<Choice?> pickModel(BuildContext context, Desk desk, String? directory, Choice? now) async {
  var chosen = now;
  await sheet<void>(
    context,
    (_) => _Models(desk: desk, directory: directory, now: now, onChange: (own) => chosen = own),
  );
  return chosen == now ? null : chosen;
}

class _Models extends StatefulWidget {
  const _Models({required this.desk, required this.directory, required this.now, required this.onChange});
  final Desk desk;
  final String? directory;
  final Choice? now;
  final ValueChanged<Choice> onChange;
  @override
  State<_Models> createState() => _ModelsState();
}

class _ModelsState extends State<_Models> {
  static const _few = 4;
  List<Json>? _all;
  String? _wrong;
  String _maker = '';
  bool _whole = false;
  late Choice? _now = widget.now;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final all = await widget.desk.models(widget.directory);
      if (!mounted) return;
      setState(() {
        _all = all;
        _maker = maker(_now?.provider ?? all.firstOrNull?['providerID'] as String? ?? '');
      });
    } on Refused catch (error) {
      if (mounted) setState(() => _wrong = error.message);
    } on Unreachable {
      if (mounted) setState(() => _wrong = tr('Your Mac did not answer.', 'Votre Mac n’a pas répondu.'));
    }
  }

  void _take(Choice own) {
    HapticFeedback.selectionClick();
    setState(() => _now = own);
    widget.onChange(own);
  }

  void _model(Json own) {
    // The new one may not think as long.
    final kept = efforts(own).contains(_now?.variant) ? _now?.variant : null;
    _take(Choice(own['providerID'] as String, own['id'] as String, kept));
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final all = _all;
    return ConstrainedBox(
      constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(context).height * .82),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Head(tr('Model', 'Modèle'), closes: true),
          if (_wrong case final wrong?)
            Padding(
              padding: const EdgeInsets.all(40),
              child: Text(
                wrong,
                textAlign: TextAlign.center,
                style: TextStyle(color: look.soft),
              ),
            )
          else if (all == null)
            const Padding(padding: EdgeInsets.all(60), child: CupertinoActivityIndicator())
          else
            Flexible(child: _list(look, all)),
        ],
      ),
    );
  }

  Widget _list(Look look, List<Json> all) {
    final makers = {for (final own in all) maker(own['providerID'] as String)}.toList()..sort();
    final own = all.where((own) => maker(own['providerID'] as String) == _maker).toList();
    bool fast(Json own) => RegExp(r'-(ultra)?fast$').hasMatch(own['id'] as String);
    var shown = own;
    if (!_whole && own.length > _few + 1) {
      final first = own.where((own) => !fast(own)).take(_few).toSet();
      shown = own.where((own) => first.contains(own) || _now?.names(own) == true).toList();
    }
    final model = all.where((own) => _now?.names(own) == true).firstOrNull;
    final levels = efforts(model);
    return ListView(
      shrinkWrap: true,
      padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
      children: [
        if (makers.length > 1)
          SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            child: Row(
              children: [
                for (final name in makers)
                  Padding(
                    padding: const EdgeInsets.only(right: 8),
                    child: Pill(
                      name,
                      on: name == _maker,
                      onTap: () => setState(() {
                        _maker = name;
                        _whole = false;
                      }),
                    ),
                  ),
              ],
            ),
          ),
        const SizedBox(height: 14),
        Block(
          children: [
            for (final own in shown)
              Press(
                onTap: () => _model(own),
                child: Semantics(
                  selected: _now?.names(own) == true,
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(minHeight: 52),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(vertical: 9),
                      child: Row(
                        children: [
                          Expanded(
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                                Text(
                                  short(own),
                                  style: const TextStyle(fontWeight: FontWeight.w600, height: 1.3),
                                ),
                                if (_about(own) case final about?)
                                  Text(about, style: TextStyle(fontSize: 14, height: 1.3, color: look.soft)),
                              ],
                            ),
                          ),
                          if (_now?.names(own) == true) const Icon(CupertinoIcons.checkmark, size: 19),
                        ],
                      ),
                    ),
                  ),
                ),
              ),
          ],
        ),
        if (shown.length < own.length)
          Padding(
            padding: const EdgeInsets.only(top: 10),
            child: Wide(
              tr('All ${own.length} models', 'Les ${own.length} modèles'),
              () => setState(() => _whole = true),
            ),
          ),
        if (levels.isNotEmpty) ...[
          Padding(
            padding: const EdgeInsets.fromLTRB(6, 20, 6, 8),
            child: Text(
              tr('Thinking', 'Réflexion'),
              style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600, color: look.soft),
            ),
          ),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              for (final level in levels)
                Pill(
                  effort(level),
                  on: _now?.variant == level,
                  onTap: () => _take(Choice(_now!.provider, _now!.id, level)),
                ),
            ],
          ),
        ],
        Padding(
          padding: const EdgeInsets.only(top: 14),
          child: Text(
            tr('Used from your next message on.', 'Vaut dès votre prochain message.'),
            textAlign: TextAlign.center,
            style: TextStyle(fontSize: 14, color: look.soft),
          ),
        ),
      ],
    );
  }
}
