package main

import (
	"bytes"
	"encoding/binary"
	"math"
)

const (
	rate         = 22050
	soundSeconds = 60
	steps        = 12
	beep         = 0.12
)

func secondOf(volume float64) []byte {
	samples := make([]int16, rate)
	length := int(beep * rate)
	for _, start := range []float64{0, 0.2, 0.4} {
		for index := range length {
			// Soft edges, or every beep would click.
			edge := min(1, float64(index)/200, float64(length-index)/200)
			phase := 2 * math.Pi * float64(index) / rate
			samples[int(start*rate)+index] = int16(32000 * volume * edge * (0.7*math.Sin(880*phase) + 0.3*math.Sin(1760*phase)))
		}
	}
	result, _ := binary.Append(nil, binary.LittleEndian, samples)
	return result
}

// makeSound makes the sound of the alarm as a WAV file: three beeps every second, louder and louder.
func makeSound() []byte {
	const size = soundSeconds * rate * 2
	var file bytes.Buffer
	file.WriteString("RIFF")
	write := func(values ...any) {
		for _, value := range values {
			_ = binary.Write(&file, binary.LittleEndian, value)
		}
	}
	write(uint32(36 + size))
	file.WriteString("WAVEfmt ")
	// 16-bit samples of one channel.
	write(uint32(16), uint16(1), uint16(1), uint32(rate), uint32(rate*2), uint16(2), uint16(16))
	file.WriteString("data")
	write(uint32(size))
	for step := range steps {
		file.Write(bytes.Repeat(secondOf(0.1+0.9*float64(step)/(steps-1)), soundSeconds/steps))
	}
	return file.Bytes()
}
