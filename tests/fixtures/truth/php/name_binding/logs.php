<?php

trait Deep
{
    function deep()
    {
        return 3;
    }
}

trait Logs
{
    use Deep;

    function log()
    {
        return 4;
    }

    static function make($value)
    {
        return $value;
    }
}
