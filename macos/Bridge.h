#pragma once
char * _Nullable hf_start(const char * _Nonnull folder);
void hf_send(const char * _Nonnull command);
char * _Nullable hf_poll(void);
void hf_checkpoint(void);
void hf_free(char * _Nullable text);
