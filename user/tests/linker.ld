ENTRY(_start)

USER_TEXT = 0x40000;

SECTIONS {
    /* one page below the code: read by the kernel, never mapped */
    . = USER_TEXT - 0x1000;
    .header : {
        QUAD(__text_end - __text_start)
        QUAD(__rodata_end - __rodata_start)
        QUAD(__data_end - __data_start)     /* bytes in the file */
        QUAD(__bss_end - __data_start)      /* bytes in memory   */
    }

    . = USER_TEXT;
    __text_start = .;
    .text : { KEEP(*(.text.start)) *(.text .text.*) }
    __text_end = .;

    . = ALIGN(4096);
    __rodata_start = .;
    .rodata : { *(.rodata .rodata.*) *(.got .got.*) }
    __rodata_end = .;

    . = ALIGN(4096);
    __data_start = .;
    .data : { *(.data .data.*) }
    __data_end = .;
    .bss : { *(.bss .bss.*) *(COMMON) }
    __bss_end = .;

    /DISCARD/ : { *(.eh_frame .eh_frame_hdr) }
}
