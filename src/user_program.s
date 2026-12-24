.section .user.rodata, "a"
user_msg:
    .ascii  "hello from userspace\n"
user_msg_end:
text_msg:
    .ascii "Could read data from text section\n"
text_msg_end:
error_msg:
    .ascii "Executing after syscall 1 (Error)\n"
error_msg_end:
test_val:
    .quad 10

.section .user.text, "ax"
start:
    adrp    x0, user_msg
    add     x0, x0, :lo12:user_msg
    mov     x1, #(user_msg_end - user_msg)
    svc     #4

    adrp    x0, test_val
    add     x0, x0, :lo12:test_val
    ldr     x1, [x0]

    adrp    x0, text_val
    add     x0, x0, :lo12:text_val
    ldr     x1, [x0]

    adrp    x0, text_msg
    add     x0, x0, :lo12:text_msg
    mov     x1, #(text_msg_end - text_msg)
    svc     #4

exit:
    svc     #1

    adrp    x0, error_msg
    add     x0, x0, :lo12:error_msg
    mov     x1, #(error_msg_end - error_msg)
    svc     #4

    b       .

text_val:
    .quad 10
