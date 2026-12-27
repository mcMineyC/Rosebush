package main

import (
	"os"
	"slices"
	"strings"
	"time"
)

// Alarm is as it is in alarms.json. Times are seconds since 1970, and hours are those of the clock on the wall.
type Alarm struct {
	ID     int `json:"id"`
	Hour   int `json:"hour"`
	Minute int `json:"minute"`
	// Monday is 0 and Sunday is 6. Without any, it rings once.
	Days []int  `json:"days"`
	Name string `json:"name"`
	On   bool   `json:"on"`
	// When it rings again, while it rings or someone has snoozed it.
	Snooze *float64 `json:"snooze"`
	// It rings at the first time after this.
	Since float64 `json:"since"`
}

var dayNames = []string{"Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"}

func dayNumber(day time.Weekday) int { return (int(day) + 6) % 7 }

func seconds(moment time.Time) float64 { return float64(moment.UnixMicro()) / 1e6 }

// The time zone of the clock on the wall.
var zone = time.Local

// followZone notices when someone changes the time zone of the system, which Go itself reads only once.
func followZone() {
	if _, fixed := os.LookupEnv("TZ"); fixed {
		return
	}
	if contents, err := os.ReadFile("/etc/localtime"); err == nil {
		if now, err := time.LoadLocationFromTZData("Local", contents); err == nil {
			zone = now
		}
	}
}

func moment(seconds float64) time.Time { return time.UnixMicro(int64(seconds * 1e6)).In(zone) }

// next is the first time after this at which the clock shows the alarm's time, on one of its days if it has any.
func (alarm *Alarm) next(after time.Time) time.Time {
	year, month, day := after.Date()
	for later := range 9 {
		// Date puts days past the end of the month right, and knows about daylight saving time.
		moment := time.Date(year, month, day+later, alarm.Hour, alarm.Minute, 0, 0, after.Location())
		// When the clocks go forward, they skip some times. Such an alarm rings that much later, and not earlier.
		if skipped := alarm.Hour*60 + alarm.Minute - moment.Hour()*60 - moment.Minute(); skipped > 0 {
			moment = moment.Add(time.Duration(skipped) * time.Minute)
		}
		if moment.After(after) && (len(alarm.Days) == 0 || slices.Contains(alarm.Days, dayNumber(moment.Weekday()))) {
			return moment
		}
	}
	return time.Time{}
}

// due is when it rings next, or zero if it is off. It can be in the past if nobody was there to ring it.
func (alarm *Alarm) due() time.Time {
	if alarm.Snooze != nil {
		return moment(*alarm.Snooze)
	}
	if alarm.On {
		return alarm.next(moment(alarm.Since))
	}
	return time.Time{}
}

func namesOf(days []int, order []time.Weekday) string {
	switch {
	case len(days) == 7:
		return "Every day"
	case slices.Equal(days, []int{0, 1, 2, 3, 4}):
		return "Weekdays"
	case slices.Equal(days, []int{5, 6}):
		return "Weekends"
	}
	var names []string
	for _, day := range order {
		if number := dayNumber(day); slices.Contains(days, number) {
			names = append(names, dayNames[number])
		}
	}
	return strings.Join(names, ", ")
}

// dayName is such as "Tomorrow".
func dayName(then, now time.Time) string {
	// In UTC, every day has 24 hours.
	midnight := func(moment time.Time) time.Time {
		year, month, day := moment.Date()
		return time.Date(year, month, day, 0, 0, 0, 0, time.UTC)
	}
	switch days := int(midnight(then).Sub(midnight(now.In(then.Location()))).Hours() / 24); {
	case days <= 0:
		return "Today"
	case days == 1:
		return "Tomorrow"
	}
	return dayNames[dayNumber(then.Weekday())]
}
