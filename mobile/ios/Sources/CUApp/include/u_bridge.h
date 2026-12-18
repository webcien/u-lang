#ifndef U_BRIDGE_H
#define U_BRIDGE_H

#ifdef __cplusplus
extern "C" {
#endif

/**
 * Starts the compiled U-Lang program on iOS and returns its exit code.
 * Safe to invoke from a background dispatch queue; subsequent calls
 * return the initial exit code without re-executing the U entry point.
 */
int u_ios_start(void);

#ifdef __cplusplus
}
#endif

#endif /* U_BRIDGE_H */
