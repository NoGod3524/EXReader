// SPDX-License-Identifier: MIT
import Foundation
import AVFoundation
import Combine

final class SpeechController: NSObject, ObservableObject, AVSpeechSynthesizerDelegate {
    @Published private(set) var speaking = false
    @Published private(set) var paused = false
    @Published private(set) var status = "点击朗读当前页"
    private let synthesizer = AVSpeechSynthesizer()

    override init() {
        super.init()
        synthesizer.delegate = self
    }

    private func containsCJK(_ text: String) -> Bool {
        for scalar in text.unicodeScalars {
            let value = scalar.value
            if (0x4E00...0x9FFF).contains(value) || (0x3400...0x4DBF).contains(value) ||
                (0x3040...0x30FF).contains(value) {
                return true
            }
        }
        return false
    }

    func speak(_ text: String) {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            status = "当前页没有可朗读文字"
            return
        }
        stop()
        #if os(iOS)
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(.playback, mode: .spokenAudio, options: [])
        try? session.setActive(true)
        #endif
        let utterance = AVSpeechUtterance(string: String(trimmed.prefix(12000)))
        utterance.voice = AVSpeechSynthesisVoice(language: containsCJK(trimmed) ? "zh-CN" : "en-US")
        utterance.rate = AVSpeechUtteranceDefaultSpeechRate
        utterance.pitchMultiplier = 1.0
        synthesizer.speak(utterance)
        speaking = true
        paused = false
        status = "正在朗读当前页"
    }

    func togglePause() {
        guard speaking else { return }
        if synthesizer.isPaused {
            synthesizer.continueSpeaking()
            paused = false
            status = "正在朗读当前页"
        } else {
            synthesizer.pauseSpeaking(at: .immediate)
            paused = true
            status = "朗读已暂停"
        }
    }

    func stop() {
        if synthesizer.isSpeaking || synthesizer.isPaused {
            synthesizer.stopSpeaking(at: .immediate)
        }
        if speaking || paused {
            speaking = false
            paused = false
            status = "朗读已停止"
        }
    }

    func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        DispatchQueue.main.async {
            self.speaking = false
            self.paused = false
            self.status = "本页朗读完毕"
        }
    }

    func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {
        DispatchQueue.main.async {
            self.speaking = false
            self.paused = false
        }
    }
}
