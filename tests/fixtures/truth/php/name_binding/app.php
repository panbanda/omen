<?php

require 'logs.php';

class Base
{
    function log()
    {
        return 1;
    }
}

class Job extends Base
{
    use Logs;

    function run()
    {
        return $this->log();
    }

    function deeper()
    {
        return $this->deep();
    }

    function parentLog()
    {
        return parent::log();
    }

    function otherCase()
    {
        return HELPER();
    }

    function comment()
    {
        return self::Make(1 /* one */);
    }
}

function helper()
{
    return 2;
}

echo (new Job())->run();
