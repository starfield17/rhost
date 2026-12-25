#ifndef RHOST_NETNS_H
#define RHOST_NETNS_H
#include <sys/types.h>
int rh_netns_probe(void);
int rh_netns_enter(int in_userns);
int rh_netns_send_listener(int pair_fd, unsigned *local_port);
int rh_netns_recv_listener(int pair_fd);
#endif
