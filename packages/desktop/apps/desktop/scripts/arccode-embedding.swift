import Foundation
import NaturalLanguage

// One local batch per invocation. Text never appears in argv, files or diagnostics.
struct Vector: Encodable {
    let model: String
    let bytes: Data
}

var models: [NLLanguage: NLEmbedding] = [:]
var dictionaries: [NLLanguage: NLEmbedding] = [:]
let tagger = NLTagger(tagSchemes: [.lexicalClass, .lemma])
let categories: Set<NLTag> = [.noun, .verb, .adjective, .otherWord]

func normalized(_ values: [Double]) -> [Double] {
    let length = sqrt(values.reduce(0) { $0 + $1 * $1 })
    return length > 0 ? values.map { $0 / length } : values
}

// Combine sentence context with lemmas so common question forms do not dominate technical terms.
func topics(_ text: String, language: NLLanguage, dictionary: NLEmbedding) -> [Double] {
    let range = text.startIndex..<text.endIndex
    tagger.string = text
    tagger.setLanguage(language, range: range)
    var sum = [Double](repeating: 0, count: dictionary.dimension)
    tagger.enumerateTags(in: range, unit: .word, scheme: .lexicalClass, options: [.omitPunctuation, .omitWhitespace]) { tag, span in
        guard let tag, categories.contains(tag) else { return true }
        let word = text[span].lowercased()
        let lemma = tagger.tag(at: span.lowerBound, unit: .word, scheme: .lemma).0?.rawValue ?? word
        guard word.count >= 3, let vector = dictionary.vector(for: lemma) ?? dictionary.vector(for: word) else { return true }
        for (index, value) in normalized(vector).enumerated() { sum[index] += value }
        return true
    }
    return normalized(sum)
}

func embed(_ text: String) -> Vector? {
    guard let language = NLLanguageRecognizer.dominantLanguage(for: text),
          let model = models[language] ?? NLEmbedding.sentenceEmbedding(for: language) else { return nil }
    models[language] = model
    guard let sentence = model.vector(for: text) else { return nil }
    var key = "\(language.rawValue):\(model.revision)"
    var values = normalized(sentence)
    if let dictionary = dictionaries[language] ?? NLEmbedding.wordEmbedding(for: language) {
        dictionaries[language] = dictionary
        key += ":\(dictionary.revision)"
        values += topics(text, language: language, dictionary: dictionary).map { $0 * 1.5 }
    }
    guard values.allSatisfy(\.isFinite), let peak = values.map(abs).max(), peak > 0 else { return nil }
    let bytes = values.map { UInt8(bitPattern: Int8(clamping: Int(($0 / peak * 127).rounded()))) }
    return Vector(model: key, bytes: Data(bytes))
}

do {
    let sentences = try JSONDecoder().decode([String].self, from: FileHandle.standardInput.readDataToEndOfFile())
    let vectors = sentences.map { sentence in autoreleasepool { embed(sentence) } }
    FileHandle.standardOutput.write(try JSONEncoder().encode(vectors))
} catch {
    exit(1)
}
