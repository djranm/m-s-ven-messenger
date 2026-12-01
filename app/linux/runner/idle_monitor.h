#ifndef RUNNER_IDLE_MONITOR_H_
#define RUNNER_IDLE_MONITOR_H_

#include <flutter_linux/flutter_linux.h>

// Registers the `org.msven.msv/idle` method channel: `idleSeconds` returns
// the seconds since the last user input anywhere in the desktop session, or
// null when no backend works (see idle_monitor.cc). Used for presence (F020).
void idle_monitor_register(FlBinaryMessenger* messenger);

#endif  // RUNNER_IDLE_MONITOR_H_
