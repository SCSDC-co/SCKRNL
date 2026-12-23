.section .user.rodata, "a"
user_msg:
    .ascii  "hello from EL0\n"
user_msg_end:
syscall_test_msg:
    .ascii  "Syscall call from x8 works\n"
syscall_test_msg_end:

.section .user.text, "ax"
    adrp    x0, user_msg
    add     x0, x0, :lo12:user_msg
    mov     x1, #(user_msg_end - user_msg)
    svc     #4

    adrp    x0, syscall_test_msg
    add     x0, x0, :lo12:syscall_test_msg
    mov     x1, #(syscall_test_msg_end - syscall_test_msg)

    mov     x8, #4
    svc     #0xFFFF

    svc     #1
    b       .
