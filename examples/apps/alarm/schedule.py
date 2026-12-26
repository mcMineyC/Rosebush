"""When an alarm rings. Times are seconds since 1970, and hours are those of the clock on the wall."""

import time

DAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]


def next_time(alarm, after):
    """The first time after `after` at which the clock shows the alarm's time, on one of its days if it has any."""
    today = time.localtime(after)
    for later in range(9):
        # mktime puts days past the end of the month right, and knows about daylight saving time.
        moment = time.mktime((today.tm_year, today.tm_mon, today.tm_mday + later, alarm["hour"], alarm["minute"], 0, 0, 0, -1))
        if moment > after and (not alarm["days"] or time.localtime(moment).tm_wday in alarm["days"]):
            return moment
    return None


def due(alarm):
    """When it rings next, or `None` if it is off. Can be in the past if nobody was there to ring it."""
    if alarm["snooze"]:
        return alarm["snooze"]
    return next_time(alarm, alarm["since"]) if alarm["on"] else None


def day_names(days, order=range(7)):
    if len(days) == 7:
        return "Every day"
    if days == [0, 1, 2, 3, 4]:
        return "Weekdays"
    if days == [5, 6]:
        return "Weekends"
    return ", ".join(DAYS[day] for day in order if day in days)


def day_name(moment, now):
    """Such as "Tomorrow"."""
    then, today = time.localtime(moment), time.localtime(now)
    midnight = time.mktime((today.tm_year, today.tm_mon, today.tm_mday, 0, 0, 0, 0, 0, -1))
    # Days have 23 to 25 hours.
    days = round((time.mktime((then.tm_year, then.tm_mon, then.tm_mday, 0, 0, 0, 0, 0, -1)) - midnight) / 86400)
    return "Today" if days <= 0 else "Tomorrow" if days == 1 else DAYS[then.tm_wday]
