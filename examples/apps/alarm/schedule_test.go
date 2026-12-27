package main

import (
	"testing"
	"time"
)

func TestAlarmsRingOnTheirDays(t *testing.T) {
	berlin, err := time.LoadLocation("Europe/Berlin")
	if err != nil {
		t.Skip(err)
	}
	// A Saturday. The clocks go forward in the night.
	now := time.Date(2026, 3, 28, 7, 0, 0, 0, berlin)
	for _, example := range []struct {
		alarm Alarm
		next  string
	}{
		{Alarm{Hour: 7}, "Sun 29 07:00 +0200"},
		// There is no 2:30 in that night.
		{Alarm{Hour: 2, Minute: 30}, "Sun 29 03:30 +0200"},
		{Alarm{Hour: 7, Minute: 1}, "Sat 28 07:01 +0100"},
		{Alarm{Hour: 7, Days: []int{5}}, "Sat 04 07:00 +0200"},
		{Alarm{Hour: 6, Days: []int{0, 1, 2, 3, 4}}, "Mon 30 06:00 +0200"},
	} {
		if next := example.alarm.next(now).Format("Mon 02 15:04 -0700"); next != example.next {
			t.Errorf("%+v rings at %s and not at %s", example.alarm, next, example.next)
		}
	}
	if (&Alarm{Hour: 7}).due() != (time.Time{}) {
		t.Error("an alarm that is off rings")
	}
}

func TestAlarmsFollowTheTimeZone(t *testing.T) {
	defer func(before *time.Location) { zone = before }(zone)
	alarm := Alarm{Hour: 7, On: true, Since: seconds(time.Date(2026, 6, 1, 0, 0, 0, 0, time.UTC))}
	zone = time.UTC
	before := alarm.due()
	zone = time.FixedZone("", -2*60*60)
	if later := alarm.due().Sub(before); later != 2*time.Hour {
		t.Errorf("it rings %v later", later)
	}
}

func TestDaysHaveNames(t *testing.T) {
	now := time.Date(2026, 12, 31, 23, 59, 0, 0, time.UTC)
	for later, name := range map[time.Duration]string{0: "Today", time.Minute: "Tomorrow", 25 * time.Hour: "Sat"} {
		if got := dayName(now.Add(later), now); got != name {
			t.Errorf("%v later is %s and not %s", later, got, name)
		}
	}
	order := []time.Weekday{time.Sunday, time.Monday, time.Tuesday}
	if got := namesOf([]int{0, 6}, order); got != "Sun, Mon" {
		t.Error(got)
	}
}
